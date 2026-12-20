//! Request context, strict JSON extraction, idempotency and input validation.

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::http::{HeaderMap, StatusCode, header};
use leveler_client_protocol::{AttachmentKind, AttachmentRef, CommandId};
use serde::de::DeserializeOwned;

use crate::auth::Scope;
use crate::config::{
    MAX_ATTACHMENT_BYTES, MAX_ATTACHMENTS, MAX_CONTENT_CHARS, MAX_JSON_BODY_BYTES, MAX_NAME_BYTES,
};

use super::error::ApiError;

#[derive(Debug, Clone, Default)]
pub struct RequestContext {
    pub request_id: String,
}

#[derive(Debug, Clone)]
pub struct AuthContext {
    pub name: String,
    pub scope: Scope,
}

impl AuthContext {
    pub fn require(&self, required: Scope) -> Result<(), ApiError> {
        if self.scope.allows(required) {
            Ok(())
        } else {
            Err(ApiError::forbidden(format!(
                "token lacks the {} scope",
                required.as_str()
            )))
        }
    }
}

pub fn extract_json<T: DeserializeOwned>(
    _ctx: &RequestContext,
    headers: &HeaderMap,
    bytes: Result<Bytes, BytesRejection>,
) -> Result<T, ApiError> {
    let bytes = bytes.map_err(|rejection| {
        if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
            ApiError::payload_too_large("request body exceeds the limit")
        } else {
            ApiError::invalid_request("invalid request body")
        }
    })?;
    if bytes.len() > MAX_JSON_BODY_BYTES {
        return Err(ApiError::payload_too_large(format!(
            "JSON body exceeds {MAX_JSON_BODY_BYTES} bytes"
        )));
    }
    require_json_content_type(headers, true)?;
    if bytes.iter().all(|byte| byte.is_ascii_whitespace()) {
        return Err(ApiError::invalid_request("request body is required"));
    }
    serde_json::from_slice::<T>(&bytes).map_err(|error| {
        let message: String = error.to_string().chars().take(200).collect();
        ApiError::invalid_request(format!("invalid request body: {message}"))
    })
}

/// Parse a JSON body that may be omitted entirely (for endpoints whose body
/// fields all have defaults). Empty/whitespace body yields `None`.
pub fn extract_optional_json<T: DeserializeOwned>(
    _ctx: &RequestContext,
    headers: &HeaderMap,
    bytes: Result<Bytes, BytesRejection>,
) -> Result<Option<T>, ApiError> {
    let bytes = bytes.map_err(|rejection| {
        if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
            ApiError::payload_too_large("request body exceeds the limit")
        } else {
            ApiError::invalid_request("invalid request body")
        }
    })?;
    if bytes.len() > MAX_JSON_BODY_BYTES {
        return Err(ApiError::payload_too_large(format!(
            "JSON body exceeds {MAX_JSON_BODY_BYTES} bytes"
        )));
    }
    if bytes.iter().all(|byte| byte.is_ascii_whitespace()) {
        return Ok(None);
    }
    require_json_content_type(headers, true)?;
    serde_json::from_slice::<T>(&bytes)
        .map(Some)
        .map_err(|error| {
            let message: String = error.to_string().chars().take(200).collect();
            ApiError::invalid_request(format!("invalid request body: {message}"))
        })
}

pub fn require_json_content_type(headers: &HeaderMap, required: bool) -> Result<(), ApiError> {
    let raw = headers.get(header::CONTENT_TYPE);
    let Some(raw) = raw else {
        return if required {
            Err(ApiError::unsupported_media_type())
        } else {
            Ok(())
        };
    };
    let Ok(value) = raw.to_str() else {
        return Err(ApiError::unsupported_media_type());
    };
    let media_type = value
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if media_type == "application/json" {
        Ok(())
    } else {
        Err(ApiError::unsupported_media_type())
    }
}

pub fn ensure_empty_body(bytes: Result<Bytes, BytesRejection>) -> Result<(), ApiError> {
    let bytes = bytes.map_err(|rejection| {
        if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
            ApiError::payload_too_large("request body exceeds the limit")
        } else {
            ApiError::invalid_request("invalid request body")
        }
    })?;
    if bytes.iter().all(|byte| byte.is_ascii_whitespace()) || bytes.as_ref() == b"{}" {
        Ok(())
    } else {
        Err(ApiError::invalid_request(
            "this endpoint does not accept a request body",
        ))
    }
}

pub fn idempotency_key(headers: &HeaderMap) -> Result<CommandId, ApiError> {
    let values: Vec<&axum::http::HeaderValue> = headers.get_all("idempotency-key").iter().collect();
    if values.len() != 1 {
        return Err(ApiError::invalid_request(
            "exactly one Idempotency-Key header is required",
        ));
    }
    let raw = values[0]
        .to_str()
        .map_err(|_| ApiError::invalid_request("invalid Idempotency-Key header"))?;
    if raw.is_empty()
        || raw.len() > 128
        || !raw
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'))
    {
        return Err(ApiError::invalid_request(
            "Idempotency-Key must be 1..=128 characters of [A-Za-z0-9._:-]",
        ));
    }
    Ok(CommandId::new(raw))
}

pub fn validate_id(raw: &str, field: &str) -> Result<(), ApiError> {
    if raw.is_empty()
        || raw.len() > 512
        || raw
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err(ApiError::invalid_request(format!("invalid {field}")));
    }
    Ok(())
}

pub fn require_expected_version(raw: Option<i64>) -> Result<i64, ApiError> {
    let Some(version) = raw else {
        return Err(ApiError::precondition_required(
            "expected_version is required and must come from the observed snapshot",
        ));
    };
    if version < 0 {
        return Err(ApiError::invalid_request(
            "expected_version must not be negative",
        ));
    }
    Ok(version)
}

pub fn validate_text(value: &str, field: &str, allow_empty: bool) -> Result<(), ApiError> {
    if !allow_empty && value.trim().is_empty() {
        return Err(ApiError::invalid_request(format!(
            "{field} must not be empty"
        )));
    }
    if value.chars().count() > MAX_CONTENT_CHARS {
        return Err(ApiError::payload_too_large(format!(
            "{field} exceeds {MAX_CONTENT_CHARS} characters"
        )));
    }
    Ok(())
}

pub fn sanitize_attachments(
    attachments: Vec<AttachmentRef>,
) -> Result<Vec<AttachmentRef>, ApiError> {
    if attachments.len() > MAX_ATTACHMENTS {
        return Err(ApiError::invalid_request(format!(
            "at most {MAX_ATTACHMENTS} attachments are allowed"
        )));
    }
    let mut clean = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        if attachment.sha256.len() != 64
            || !attachment
                .sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(ApiError::invalid_request(
                "attachment sha256 must be 64 lowercase hex characters",
            ));
        }
        if attachment.name.is_empty() || attachment.name.len() > MAX_NAME_BYTES {
            return Err(ApiError::invalid_request(
                "attachment name must be 1..=1024 bytes",
            ));
        }
        if attachment.mime_type.is_empty() || attachment.mime_type.len() > 255 {
            return Err(ApiError::invalid_request("invalid attachment mime_type"));
        }
        if attachment.id.as_str().is_empty() || attachment.id.as_str().len() > 128 {
            return Err(ApiError::invalid_request("invalid attachment id"));
        }
        if attachment.size_bytes > MAX_ATTACHMENT_BYTES {
            return Err(ApiError::invalid_request(
                "attachment size exceeds the limit",
            ));
        }
        if attachment.kind != AttachmentKind::Image {
            return Err(ApiError::invalid_request(
                "only image attachments are accepted",
            ));
        }
        // Client-supplied paths are display metadata at best; never forward
        // them into the runtime's transcript projection.
        let mut clean_ref = attachment;
        clean_ref.source_path = None;
        clean_ref.preview_path = None;
        clean.push(clean_ref);
    }
    Ok(clean)
}

pub fn parse_permission_mode(
    raw: &str,
) -> Result<leveler_client_protocol::PermissionProfile, ApiError> {
    match raw {
        "request_approval" => Ok(leveler_client_protocol::PermissionProfile::RequestApproval),
        "assisted" => Ok(leveler_client_protocol::PermissionProfile::Assisted),
        "full_access" => Ok(leveler_client_protocol::PermissionProfile::FullAccess),
        _ => Err(ApiError::invalid_request(
            "mode must be request_approval, assisted or full_access",
        )),
    }
}
