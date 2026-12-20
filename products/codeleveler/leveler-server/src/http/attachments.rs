//! Attachment upload (multipart bytes only) and session-scoped download.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Extension;
use axum::Json;
use axum::body::Body;
use axum::extract::multipart::{Multipart, MultipartRejection};
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use leveler_client_protocol::{
    ClientCommand, InteractiveRuntimeClient as _, RuntimeEvent, SessionId,
};
use leveler_local_transport::LocalRuntimeService as _;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::broadcast;

use crate::auth::Scope;
use crate::config::{MAX_ATTACHMENT_BYTES, MAX_NAME_BYTES};
use crate::state::ServerState;

use super::error::ApiError;
use super::request::{AuthContext, RequestContext, idempotency_key, validate_id};
use super::{accepted_response, deliver_command, parse_path, respond, sanitize_value};

#[derive(Debug, Deserialize)]
pub struct AttachmentUploadPath {
    pub session_id: String,
}

#[derive(Debug, Deserialize)]
pub struct AttachmentDownloadPath {
    pub session_id: String,
    pub sha256: String,
}

fn is_valid_sha256(raw: &str) -> bool {
    raw.len() == 64
        && raw
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn clean_attachment(mut value: Value) -> Value {
    sanitize_value(&mut value);
    value
}

pub async fn upload(
    State(state): State<Arc<ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<AttachmentUploadPath>, PathRejection>,
    multipart: Result<Multipart, MultipartRejection>,
) -> Response {
    let respond_context = context.clone();
    respond(
        &respond_context,
        upload_inner(state, auth, headers, path, multipart).await,
    )
}

async fn upload_inner(
    state: Arc<ServerState>,
    auth: AuthContext,
    headers: HeaderMap,
    path: Result<Path<AttachmentUploadPath>, PathRejection>,
    multipart: Result<Multipart, MultipartRejection>,
) -> Result<Response, ApiError> {
    auth.require(Scope::Write)?;
    let path = parse_path(path)?;
    validate_id(&path.session_id, "session_id")?;
    let key = idempotency_key(&headers)?;

    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if content_type != "multipart/form-data" {
        return Err(ApiError::unsupported_media_type());
    }
    let mut multipart =
        multipart.map_err(|_| ApiError::invalid_request("invalid multipart body"))?;

    let mut name: Option<String> = None;
    let mut file: Option<Vec<u8>> = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| ApiError::invalid_request("invalid multipart body"))?
    {
        let field_name = field.name().unwrap_or("").to_string();
        match field_name.as_str() {
            "name" => {
                if name.is_some() {
                    return Err(ApiError::invalid_request("duplicate `name` field"));
                }
                let bytes = field
                    .bytes()
                    .await
                    .map_err(|_| ApiError::invalid_request("invalid multipart field"))?;
                if bytes.is_empty() || bytes.len() > MAX_NAME_BYTES {
                    return Err(ApiError::invalid_request(format!(
                        "name must be 1..={MAX_NAME_BYTES} bytes"
                    )));
                }
                let text = String::from_utf8(bytes.to_vec())
                    .map_err(|_| ApiError::invalid_request("name must be UTF-8"))?;
                if text.trim().is_empty() || text.chars().any(char::is_control) {
                    return Err(ApiError::invalid_request("name is invalid"));
                }
                name = Some(text);
            }
            "file" => {
                if file.is_some() {
                    return Err(ApiError::invalid_request("duplicate `file` field"));
                }
                let bytes = field.bytes().await.map_err(|rejection| {
                    if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
                        ApiError::payload_too_large("multipart body exceeds the limit")
                    } else {
                        ApiError::invalid_request("invalid multipart field")
                    }
                })?;
                if bytes.len() as u64 > MAX_ATTACHMENT_BYTES {
                    return Err(ApiError::payload_too_large(format!(
                        "attachment exceeds {MAX_ATTACHMENT_BYTES} bytes"
                    )));
                }
                if bytes.is_empty() {
                    return Err(ApiError::invalid_request("attachment file is empty"));
                }
                file = Some(bytes.to_vec());
            }
            _ => return Err(ApiError::invalid_request("unknown multipart field")),
        }
    }
    let Some(name) = name else {
        return Err(ApiError::invalid_request("missing `name` field"));
    };
    let Some(file) = file else {
        return Err(ApiError::invalid_request("missing `file` field"));
    };
    let base64 = base64::engine::general_purpose::STANDARD.encode(&file);
    let session_id = SessionId::new(path.session_id);
    // Subscribe before delivery so the completion event cannot be missed.
    let mut receiver = state.runtime.subscribe_session(&session_id);
    let command = ClientCommand::AddAttachmentData {
        session_id: session_id.clone(),
        name,
        data_base64: base64,
    };
    deliver_command(&state, &auth, &session_id, key.clone(), None, command).await?;

    if let Some(cached) = state
        .attachment_cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(key.as_str())
        .cloned()
    {
        return Ok((StatusCode::CREATED, Json(cached)).into_response());
    }

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id));
        }
        match tokio::time::timeout(remaining, receiver.recv()).await {
            Err(_) => return Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id)),
            Ok(Err(broadcast::error::RecvError::Lagged(_)))
            | Ok(Err(broadcast::error::RecvError::Closed)) => {
                return Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id));
            }
            Ok(Ok(RuntimeEvent::AttachmentAdded {
                attachment,
                command_id: Some(command_id),
            })) if command_id == key => {
                let value = clean_attachment(
                    serde_json::to_value(&attachment).map_err(|_| ApiError::internal_error())?,
                );
                let mut cache = state
                    .attachment_cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if cache.len() >= 1024 {
                    cache.clear();
                }
                cache.insert(key.as_str().to_string(), value.clone());
                return Ok((StatusCode::CREATED, Json(value)).into_response());
            }
            Ok(Ok(RuntimeEvent::AttachmentProcessingFailed {
                error,
                command_id: Some(command_id),
            })) if command_id == key => {
                return Err(ApiError::runtime_rejected(state.sanitize_message(&error)));
            }
            Ok(Ok(_)) => {}
        }
    }
}

pub async fn download(
    State(state): State<Arc<ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    path: Result<Path<AttachmentDownloadPath>, PathRejection>,
) -> Response {
    respond(&context, download_inner(state, auth, path).await)
}

async fn download_inner(
    state: Arc<ServerState>,
    auth: AuthContext,
    path: Result<Path<AttachmentDownloadPath>, PathRejection>,
) -> Result<Response, ApiError> {
    auth.require(Scope::Read)?;
    let path = parse_path(path)?;
    validate_id(&path.session_id, "session_id")?;
    if !is_valid_sha256(&path.sha256) {
        return Err(ApiError::invalid_request(
            "sha256 must be 64 lowercase hex characters",
        ));
    }
    let bytes = state
        .runtime
        .fetch_session_attachment(&SessionId::new(path.session_id), &path.sha256)
        .await
        .map_err(|_| ApiError::attachment_not_found())?;
    let content_type = HeaderValue::from_str(&bytes.mime_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    let size = bytes.bytes.len();
    let mut response = Response::new(Body::from(bytes.bytes));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, content_type);
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    if let Ok(etag) = HeaderValue::from_str(&format!("\"{}\"", path.sha256)) {
        headers.insert(header::ETAG, etag);
    }
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    headers.insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}
