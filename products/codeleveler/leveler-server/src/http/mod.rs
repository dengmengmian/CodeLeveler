//! HTTP REST + SSE adapter: router, middleware and discovery endpoints.

pub mod attachments;
mod bots;
pub mod error;
pub mod request;
pub mod sessions;
pub mod sse;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use axum::extract::rejection::PathRejection;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use leveler_client_protocol::{
    ClientCommand, CommandEnvelope, CommandId, InteractiveRuntimeClient as _, PROTOCOL_VERSION,
    ProtocolEnvelope, SessionId,
};
use leveler_local_transport::LocalRuntimeService as _;
use leveler_model::ModelRuntime as _;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::auth::{Scope, TokenPrincipal};
use crate::bootstrap::model_configured;
use crate::config::{
    MAX_ATTACHMENT_BYTES, MAX_JSON_BODY_BYTES, MAX_MULTIPART_BODY_BYTES, REQUEST_TIMEOUT_SECS,
    SSE_KEEPALIVE_SECS,
};
use crate::policy::PolicyError;
use crate::state::{ServerState, evaluate_readiness};

use error::ApiError;
use request::{AuthContext, RequestContext};

pub fn router(state: Arc<ServerState>) -> Router {
    let upload = post(attachments::upload).layer(DefaultBodyLimit::max(MAX_MULTIPART_BODY_BYTES));
    let routes = Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/v1/info", get(info))
        .route("/v1/capabilities", get(capabilities))
        .route("/v1/models", get(models))
        .route("/v1/workspace", get(workspace))
        .route("/v1/bots", get(bots::read))
        .route("/v1/bots/{bot_id}", get(bots::read))
        .route("/v1/bots/{bot_id}/events", get(bots::events))
        .route("/v1/bots/{bot_id}/{collection}", get(bots::read))
        .route("/v1/bots/{bot_id}/{collection}/{id}", get(bots::read))
        .route(
            "/v1/sessions",
            get(sessions::list_sessions).post(sessions::create_session),
        )
        .route(
            "/v1/sessions/{session_id}",
            get(sessions::get_session).delete(sessions::delete_session),
        )
        .route("/v1/sessions/{session_id}/events", get(sse::session_events))
        .route(
            "/v1/sessions/{session_id}/messages",
            post(sessions::submit_message),
        )
        .route("/v1/sessions/{session_id}/goals", post(sessions::run_goal))
        .route(
            "/v1/sessions/{session_id}/resume",
            post(sessions::resume_task),
        )
        .route(
            "/v1/sessions/{session_id}/turns/steer",
            post(sessions::steer_turn),
        )
        .route(
            "/v1/sessions/{session_id}/turns/cancel",
            post(sessions::cancel_turn),
        )
        .route(
            "/v1/sessions/{session_id}/turns/interrupt",
            post(sessions::interrupt_turn),
        )
        .route(
            "/v1/sessions/{session_id}/tasks/cancel",
            post(sessions::cancel_task),
        )
        .route(
            "/v1/sessions/{session_id}/approvals/{approval_id}/decision",
            post(sessions::approval_decision),
        )
        .route(
            "/v1/sessions/{session_id}/clarifications/{clarification_id}/answer",
            post(sessions::answer_clarification),
        )
        .route(
            "/v1/sessions/{session_id}/definition-trust/{request_id}/decision",
            post(sessions::definition_trust_decision),
        )
        .route("/v1/sessions/{session_id}/model", put(sessions::put_model))
        .route(
            "/v1/sessions/{session_id}/thinking",
            put(sessions::put_thinking),
        )
        .route(
            "/v1/sessions/{session_id}/permission",
            put(sessions::put_permission),
        )
        .route(
            "/v1/sessions/{session_id}/collaboration",
            put(sessions::put_collaboration),
        )
        .route(
            "/v1/sessions/{session_id}/plan/confirm",
            post(sessions::confirm_plan),
        )
        .route(
            "/v1/sessions/{session_id}/recovery/acknowledge",
            post(sessions::acknowledge_recovery),
        )
        .route(
            "/v1/sessions/{session_id}/context/compact",
            post(sessions::compact_context),
        )
        .route(
            "/v1/sessions/{session_id}/rename",
            post(sessions::rename_session),
        )
        .route(
            "/v1/sessions/{session_id}/archive",
            post(sessions::archive_session),
        )
        .route(
            "/v1/sessions/{session_id}/unarchive",
            post(sessions::unarchive_session),
        )
        .route(
            "/v1/sessions/{session_id}/fork",
            post(sessions::fork_session),
        )
        .route(
            "/v1/sessions/{session_id}/checkpoints/{checkpoint_id}/restore",
            post(sessions::restore_checkpoint),
        )
        .route(
            "/v1/sessions/{session_id}/children/{child_id}/cancel",
            post(sessions::cancel_child),
        )
        .route(
            "/v1/sessions/{session_id}/tool-calls/{call_id}/cancel",
            post(sessions::cancel_tool_call),
        )
        .route(
            "/v1/sessions/{session_id}/background/{task_id}/cancel",
            post(sessions::cancel_background_task),
        )
        .route("/v1/sessions/{session_id}/attachments", upload)
        .route(
            "/v1/sessions/{session_id}/attachments/{sha256}",
            get(attachments::download),
        )
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ));
    routes
        .layer(middleware::from_fn_with_state(
            state.clone(),
            request_context_middleware,
        ))
        .with_state(state)
}

pub(crate) fn parse_path<T: DeserializeOwned>(
    path: Result<AxumPath<T>, PathRejection>,
) -> Result<T, ApiError> {
    path.map(|path| path.0)
        .map_err(|_| ApiError::invalid_request("invalid path parameter"))
}

/// Remove local-only filesystem metadata from JSON projections before they
/// leave the process.
pub(crate) fn sanitize_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.remove("preview_path");
            map.remove("source_path");
            for child in map.values_mut() {
                sanitize_value(child);
            }
        }
        Value::Array(items) => {
            for child in items {
                sanitize_value(child);
            }
        }
        _ => {}
    }
}

pub(crate) fn policy_to_api(error: PolicyError) -> ApiError {
    match error {
        PolicyError::Forbidden(message) => ApiError::forbidden(message),
        PolicyError::Denied(message) => ApiError::policy_denied(message),
    }
}

pub(crate) fn authorize_command_or_error(
    policy: &crate::policy::Policy,
    command: &ClientCommand,
    scope: Scope,
) -> Result<(), ApiError> {
    policy
        .authorize_command(command, scope)
        .map_err(policy_to_api)
}

pub(crate) async fn deliver_command(
    state: &Arc<ServerState>,
    auth: &AuthContext,
    session_id: &SessionId,
    command_id: CommandId,
    expected_version: Option<i64>,
    command: ClientCommand,
) -> Result<(), ApiError> {
    if let Some(target) = command.session_id()
        && target != session_id
    {
        return Err(ApiError::invalid_request(
            "command target does not match the path session_id",
        ));
    }
    authorize_command_or_error(&state.policy, &command, auth.scope)?;
    // A session created by a trusted local client (or an earlier deployment
    // with FullAccess enabled) must never become a remote FullAccess path when
    // this deployment does not allow it.
    if !state.policy.allow_full_access {
        match state.runtime.persisted_permission_mode(session_id).await {
            Ok(leveler_client_protocol::PermissionProfile::FullAccess) => {
                return Err(ApiError::policy_denied(
                    "session uses full_access, which is disabled by server policy",
                ));
            }
            Ok(_) => {}
            Err(leveler_client_protocol::ClientError::SessionNotFound(_)) => {
                return Err(ApiError::session_not_found());
            }
            Err(error) => return Err(error::from_client_error(state, error)),
        }
    }
    let envelope = CommandEnvelope {
        command_id,
        session_id: session_id.clone(),
        expected_version,
        issued_at: leveler_core::now().to_rfc3339(),
        command,
    };
    state
        .runtime
        .deliver_protocol_with_source(
            ProtocolEnvelope::wrap(envelope),
            leveler_client_protocol::CommandSource::RemoteService,
        )
        .await
        .map_err(|error| error::from_client_error(state, error))
}

pub(crate) fn accepted_response(
    status: StatusCode,
    command_id: &CommandId,
    session_id: &SessionId,
) -> Response {
    (
        status,
        Json(json!({
            "command_id": command_id.as_str(),
            "session_id": session_id.as_str(),
            "accepted": true,
        })),
    )
        .into_response()
}

async fn request_context_middleware(
    State(_state): State<Arc<ServerState>>,
    mut request: Request,
    next: Next,
) -> Response {
    let request_id = new_request_id();
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let started = Instant::now();
    request.extensions_mut().insert(RequestContext {
        request_id: request_id.clone(),
    });
    let streaming =
        method == Method::GET && path.ends_with("/events") && path.starts_with("/v1/sessions/");
    let mut response = if streaming || path == "/healthz" || path == "/readyz" {
        next.run(request).await
    } else {
        match tokio::time::timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS), next.run(request))
            .await
        {
            Ok(response) => response,
            Err(_) => ApiError::query_timeout().into_response(&request_id),
        }
    };
    if let Ok(value) = header::HeaderValue::from_str(&request_id) {
        response.headers_mut().insert("x-request-id", value);
    }
    if path.starts_with("/v1") {
        response.headers_mut().insert(
            "x-codeleveler-api-version",
            header::HeaderValue::from_static("1"),
        );
    }
    tracing::info!(
        method = %method,
        path = %path,
        status = response.status().as_u16(),
        elapsed_ms = started.elapsed().as_millis() as u64,
        request_id = %request_id,
        "http request"
    );
    response
}

async fn auth_middleware(
    State(state): State<Arc<ServerState>>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_string();
    let method = request.method().clone();
    if path == "/healthz" || path == "/readyz" {
        return next.run(request).await;
    }
    let context = request
        .extensions()
        .get::<RequestContext>()
        .cloned()
        .unwrap_or_default();
    let principal = match authenticate(&state, request.headers()) {
        Ok(principal) => principal,
        Err(error) => return error.into_response(&context.request_id),
    };
    if state.is_draining() && blocked_during_drain(&method, &path) {
        return ApiError::draining().into_response(&context.request_id);
    }
    request.extensions_mut().insert(AuthContext {
        name: principal.name,
        scope: principal.scope,
    });
    next.run(request).await
}

fn authenticate(state: &ServerState, headers: &HeaderMap) -> Result<TokenPrincipal, ApiError> {
    let values: Vec<&header::HeaderValue> = headers.get_all(header::AUTHORIZATION).iter().collect();
    if values.len() != 1 {
        return Err(ApiError::unauthorized());
    }
    let raw = values[0].to_str().map_err(|_| ApiError::unauthorized())?;
    let mut parts = raw.splitn(2, ' ');
    let scheme = parts.next().unwrap_or("");
    if !scheme.eq_ignore_ascii_case("bearer") {
        return Err(ApiError::unauthorized());
    }
    let token = parts.next().unwrap_or("").trim();
    if token.is_empty() || token.chars().any(char::is_whitespace) {
        return Err(ApiError::unauthorized());
    }
    state
        .tokens
        .authenticate(token)
        .ok_or_else(ApiError::unauthorized)
}

/// Routes blocked during draining. Already-running work may still be queried,
/// subscribed, approved, clarified, cancelled, or acknowledged; creating
/// sessions and starting new work is refused.
pub fn blocked_during_drain(method: &Method, path: &str) -> bool {
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return false;
    }
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    if *method == Method::POST
        && segments.len() >= 5
        && segments[0] == "v1"
        && segments[1] == "sessions"
    {
        match (segments[3], segments.len()) {
            ("approvals", 6) if segments[5] == "decision" => return false,
            ("clarifications", 6) if segments[5] == "answer" => return false,
            ("definition-trust", 6) if segments[5] == "decision" => return false,
            ("turns", 5) if segments[4] == "cancel" || segments[4] == "interrupt" => return false,
            ("tasks", 5) if segments[4] == "cancel" => return false,
            ("recovery", 5) if segments[4] == "acknowledge" => return false,
            _ => {}
        }
    }
    true
}

fn new_request_id() -> String {
    let mut bytes = [0u8; 8];
    if getrandom::getrandom(&mut bytes).is_ok() {
        let mut id = String::from("srv-");
        for byte in bytes {
            use std::fmt::Write as _;
            let _ = write!(id, "{byte:02x}");
        }
        id
    } else {
        format!("srv-{:x}", std::process::id())
    }
}

fn context(request: &Request) -> RequestContext {
    request
        .extensions()
        .get::<RequestContext>()
        .cloned()
        .unwrap_or_default()
}

async fn not_found(request: Request) -> Response {
    let context = context(&request);
    ApiError::not_found("not found").into_response(&context.request_id)
}

async fn method_not_allowed(request: Request) -> Response {
    let context = context(&request);
    ApiError::method_not_allowed().into_response(&context.request_id)
}

pub(crate) fn respond(context: &RequestContext, result: Result<Response, ApiError>) -> Response {
    match result {
        Ok(response) => response,
        Err(error) => error.into_response(&context.request_id),
    }
}

async fn healthz() -> Response {
    Json(json!({"status": "ok"})).into_response()
}

async fn readyz(State(state): State<Arc<ServerState>>) -> Response {
    let recovery = state.app.startup_recovery_status();
    let readiness = evaluate_readiness(
        state.listening.load(Ordering::SeqCst),
        state.ownership.load(Ordering::SeqCst),
        recovery.as_ref(),
        state.is_draining(),
    );
    let checks = json!({
        "listening": readiness.listening,
        "ownership": readiness.ownership,
        "recovery": readiness.recovery,
        "draining": readiness.draining,
    });
    let model = json!({"configured": model_configured(&state.app, &state.default_model)});
    if readiness.ready {
        (
            StatusCode::OK,
            Json(json!({
                "status": "ready",
                "checks": checks,
                "model": model,
                "warnings": [],
            })),
        )
            .into_response()
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "status": "not_ready",
                "checks": checks,
                "model": model,
                "reasons": readiness.reasons,
                "retryable": true,
            })),
        )
            .into_response()
    }
}

async fn info(
    State(state): State<Arc<ServerState>>,
    Extension(_auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
) -> Response {
    respond(&context, info_inner(state).await)
}

async fn info_inner(state: Arc<ServerState>) -> Result<Response, ApiError> {
    let runtime_info = state
        .runtime
        .runtime_info()
        .await
        .map_err(|_| ApiError::internal_error())?;
    let runtime = serde_json::to_value(&runtime_info).map_err(|_| ApiError::internal_error())?;
    Ok(Json(json!({
        "api_version": "v1",
        "server": {
            "listen": state.listen.to_string(),
            "started_at": state.started_at,
            "draining": state.is_draining(),
        },
        "runtime": runtime,
        "limits": {
            "max_json_body_bytes": MAX_JSON_BODY_BYTES,
            "max_attachment_bytes": MAX_ATTACHMENT_BYTES,
            "sse_keepalive_secs": SSE_KEEPALIVE_SECS,
        },
    }))
    .into_response())
}

async fn capabilities(
    State(state): State<Arc<ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Read)?;
            let browser = state.app.browser_capability_fact().await;
            let bot_read = state.tokens.permits_bot_reads(&auth.name, &state.workspace);
            Ok(Json(capabilities_body(&state, &browser, bot_read)).into_response())
        }
        .await,
    )
}

fn browser_capability_json(
    fact: &leveler_browser::BrowserCapabilityFact,
    sanitize: impl Fn(&str) -> String,
) -> Value {
    let mut browser = json!({
        "available": fact.tool_available,
        "installed": fact.installed,
        "supported_candidate": fact.supported_candidate,
        "default_available": fact.default_available,
        "tool_available": fact.tool_available,
        "candidates": fact.candidates,
        "live": fact.live,
        "live_connected": fact.live_connected,
    });
    if let Some(product) = fact.default_product {
        browser["product"] = json!(product.as_str());
    }
    if let Some(candidate) = &fact.default_candidate {
        browser["candidate"] = json!(candidate);
    }
    if let Some(reason) = &fact.default_reason {
        browser["default_reason"] = json!(sanitize(reason));
    }
    if let Some(product) = fact.live_product {
        browser["live_product"] = json!(product.as_str());
    }
    if let Some(candidate) = &fact.live_candidate {
        browser["live_candidate"] = json!(candidate);
    }
    if let Some(capabilities) = &fact.live_capabilities {
        browser["live_capabilities"] = serde_json::to_value(capabilities).unwrap_or(Value::Null);
    }
    if let Some(reason) = &fact.reason {
        browser["reason"] = json!(sanitize(reason));
    }
    browser
}

fn capabilities_body(
    state: &ServerState,
    browser_fact: &leveler_browser::BrowserCapabilityFact,
    bot_read: bool,
) -> Value {
    let browser = browser_capability_json(browser_fact, |message| state.sanitize_message(message));
    let computer_use = if leveler_cua::ComputerUse::platform_supported() {
        json!({"supported": true})
    } else {
        json!({"supported": false, "reason": format!("platform unsupported ({})", std::env::consts::OS)})
    };
    let schedule = json!({
        "backend": leveler_schedule::wakeup::backend_name(),
        "resident_dispatch": false,
    });
    json!({
        "api_version": "v1",
        "features": {
            "sessions": true,
            "events_sse": true,
            "bot_read": bot_read,
            "bot_events_sse": bot_read,
            "attachments": true,
            "approvals": true,
            "clarifications": true,
            "steering": true,
            "plan": true,
            "recovery_ack": true,
            "direct_execution": false,
            "terminal": false,
            "full_access_allowed": state.policy.allow_full_access,
            "auto_approve": state.policy.auto_approve,
            "deny_network": state.policy.deny_network,
            "browser": browser,
            "computer_use": computer_use,
            "schedule": schedule,
        },
        "protocol": PROTOCOL_VERSION,
    })
}

async fn models(
    State(state): State<Arc<ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Read)?;
            let registry = state.app.registry();
            let mut models = Vec::new();
            for reference in state.app.model_refs() {
                let profile = registry
                    .profile(&reference)
                    .await
                    .map_err(|_| ApiError::internal_error())?;
                models.push(json!({
                    "id": reference.to_string(),
                    "provider": reference.provider,
                    "model_id": profile.model_id,
                    "context_window": profile.limits.context_window,
                    "vision": profile.capabilities.vision,
                }));
            }
            Ok(Json(json!({
                "models": models,
                "default": state.default_model.as_ref().map(ToString::to_string),
            }))
            .into_response())
        }
        .await,
    )
}

async fn workspace(
    State(state): State<Arc<ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Read)?;
            Ok(Json(workspace_body(&state)).into_response())
        }
        .await,
    )
}

fn workspace_body(state: &ServerState) -> Value {
    let root = &state.workspace;
    let is_repo = root.join(".git").exists();
    json!({
        "root": root.display().to_string(),
        "exists": root.is_dir(),
        "is_repo": is_repo,
        "branch": if is_repo { git_branch(root) } else { None },
        "config_fingerprint": state.app.config_fingerprint(),
    })
}

fn git_branch(root: &Path) -> Option<String> {
    let dot_git = root.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else if dot_git.is_file() {
        let content = std::fs::read_to_string(&dot_git).ok()?;
        let raw = content.trim().strip_prefix("gitdir:")?.trim();
        let path = Path::new(raw);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            root.join(path)
        }
    } else {
        return None;
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    let reference = head.strip_prefix("ref:")?.trim();
    Some(
        reference
            .strip_prefix("refs/heads/")
            .unwrap_or(reference)
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drain_admission_allows_existing_interaction_and_blocks_new_work() {
        // Read/status/snapshot and SSE reconnection are always allowed.
        assert!(!blocked_during_drain(&Method::GET, "/v1/sessions/s1"));
        assert!(!blocked_during_drain(
            &Method::GET,
            "/v1/sessions/s1/events"
        ));
        assert!(!blocked_during_drain(&Method::GET, "/v1/info"));

        // Necessary interaction with already-running work is allowed.
        assert!(!blocked_during_drain(
            &Method::POST,
            "/v1/sessions/s1/approvals/a1/decision"
        ));
        assert!(!blocked_during_drain(
            &Method::POST,
            "/v1/sessions/s1/clarifications/c1/answer"
        ));
        assert!(!blocked_during_drain(
            &Method::POST,
            "/v1/sessions/s1/definition-trust/d1/decision"
        ));
        assert!(!blocked_during_drain(
            &Method::POST,
            "/v1/sessions/s1/turns/cancel"
        ));
        assert!(!blocked_during_drain(
            &Method::POST,
            "/v1/sessions/s1/turns/interrupt"
        ));
        assert!(!blocked_during_drain(
            &Method::POST,
            "/v1/sessions/s1/tasks/cancel"
        ));
        assert!(!blocked_during_drain(
            &Method::POST,
            "/v1/sessions/s1/recovery/acknowledge"
        ));

        // Starting new work is refused while draining.
        assert!(blocked_during_drain(&Method::POST, "/v1/sessions"));
        assert!(blocked_during_drain(
            &Method::POST,
            "/v1/sessions/s1/messages"
        ));
        assert!(blocked_during_drain(&Method::POST, "/v1/sessions/s1/goals"));
        assert!(blocked_during_drain(
            &Method::POST,
            "/v1/sessions/s1/resume"
        ));
        assert!(blocked_during_drain(
            &Method::POST,
            "/v1/sessions/s1/turns/steer"
        ));
        assert!(blocked_during_drain(
            &Method::POST,
            "/v1/sessions/s1/attachments"
        ));
        assert!(blocked_during_drain(
            &Method::POST,
            "/v1/sessions/s1/plan/confirm"
        ));
        assert!(blocked_during_drain(&Method::PUT, "/v1/sessions/s1/model"));
        assert!(blocked_during_drain(
            &Method::PUT,
            "/v1/sessions/s1/permission"
        ));
        assert!(blocked_during_drain(&Method::DELETE, "/v1/sessions/s1"));
    }

    fn browser_fact(
        supported_candidate: bool,
        default_available: bool,
        default_product: Option<leveler_browser::BrowserProduct>,
        tool_available: bool,
    ) -> leveler_browser::BrowserCapabilityFact {
        leveler_browser::BrowserCapabilityFact {
            installed: true,
            supported_candidate,
            default_available,
            default_product,
            default_candidate: None,
            default_reason: None,
            tool_available,
            candidates: vec![leveler_browser::BrowserCapabilityCandidate {
                id: "chrome-for-testing:abc".into(),
                product: Some(leveler_browser::BrowserProduct::Chrome),
                name: "Google Chrome for Testing".into(),
                protocol: "cdp".into(),
                auto_eligible: true,
            }],
            live: false,
            live_connected: false,
            live_product: None,
            live_candidate: None,
            live_capabilities: None,
            reason: None,
        }
    }

    #[test]
    fn browser_capability_projection_reports_open_and_partial_defaults_accurately() {
        // Missing configured default with a usable explicit candidate: the
        // backward-compatible `available` now matches tool availability.
        let mut fact = browser_fact(true, false, None, true);
        fact.default_reason = Some("edge is not installed".into());
        let json = browser_capability_json(&fact, |message| message.to_string());
        assert_eq!(json["available"], true);
        assert_eq!(json["tool_available"], true);
        assert_eq!(json["supported_candidate"], true);
        assert_eq!(json["default_available"], false);
        assert!(json.get("product").is_none());
        assert_eq!(json["default_reason"], "edge is not installed");
        assert_eq!(json["candidates"][0]["id"], "chrome-for-testing:abc");

        // Open candidate resolved as default: available=true, candidate id
        // present, no invented built-in product id.
        let mut open = browser_fact(true, true, None, true);
        open.default_candidate = Some("open-browser".into());
        let json = browser_capability_json(&open, |message| message.to_string());
        assert_eq!(json["available"], true);
        assert_eq!(json["default_available"], true);
        assert!(json.get("product").is_none());
        assert_eq!(json["candidate"], "open-browser");

        // No drivable candidate: available=false with a sanitized reason.
        let mut none = browser_fact(false, false, None, false);
        none.installed = false;
        none.candidates.clear();
        none.reason = Some("no drivable native browser candidate".into());
        let json = browser_capability_json(&none, |message| format!("<redacted>{message}"));
        assert_eq!(json["available"], false);
        assert_eq!(json["installed"], false);
        assert_eq!(
            json["reason"],
            "<redacted>no drivable native browser candidate"
        );
    }
}
