//! HTTP error contract: stable codes, sanitized messages and request ids.

use axum::http::{StatusCode, header};
use axum::response::Response;
use leveler_client_protocol::ClientError;
use serde_json::{Value, json};

use crate::state::ServerState;

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    pub retryable: bool,
    pub details: Value,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            retryable: false,
            details: json!({}),
        }
    }

    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_request", message)
    }

    pub fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", "unauthorized")
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    pub fn policy_denied(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "policy_denied", message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    pub fn session_not_found() -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "session_not_found",
            "session not found",
        )
    }

    pub fn attachment_not_found() -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "attachment_not_found",
            "attachment not found",
        )
    }

    pub fn method_not_allowed() -> Self {
        Self::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "method not allowed",
        )
    }

    pub fn steer_conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "steer_conflict", message)
    }

    pub fn ownership_conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "ownership_conflict", message)
    }

    pub fn recovery_required(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "recovery_required", message)
    }

    pub fn outcome_unresolvable(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "outcome_unresolvable", message)
    }

    pub fn state_conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "state_conflict", message)
    }

    pub fn payload_too_large(message: impl Into<String>) -> Self {
        Self::new(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large", message)
    }

    pub fn unsupported_media_type() -> Self {
        Self::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "unsupported media type",
        )
    }

    pub fn workspace_mismatch() -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "workspace_mismatch",
            "workspace does not match the instance's bound workspace",
        )
    }

    pub fn runtime_rejected(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "runtime_rejected",
            message,
        )
    }

    pub fn precondition_required(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::PRECONDITION_REQUIRED,
            "precondition_required",
            message,
        )
    }

    pub fn at_capacity() -> Self {
        let mut error = Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            "at_capacity",
            "runtime is at capacity",
        );
        error.retryable = true;
        error
    }

    pub fn internal_error() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "internal server error; report the request id",
        )
    }

    pub fn not_ready() -> Self {
        let mut error = Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "not_ready",
            "server is not ready",
        );
        error.retryable = true;
        error
    }

    pub fn draining() -> Self {
        let mut error = Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "draining",
            "server is draining",
        );
        error.retryable = true;
        error
    }

    pub fn outcome_unknown(message: impl Into<String>) -> Self {
        let mut error = Self::new(StatusCode::SERVICE_UNAVAILABLE, "outcome_unknown", message);
        error.retryable = true;
        error
    }

    pub fn query_timeout() -> Self {
        let mut error = Self::new(
            StatusCode::GATEWAY_TIMEOUT,
            "query_timeout",
            "query timed out",
        );
        error.retryable = true;
        error
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = details;
        self
    }

    pub fn into_response(self, request_id: &str) -> Response {
        let body = json!({
            "error": {
                "code": self.code,
                "message": self.message,
                "retryable": self.retryable,
                "details": self.details,
            },
            "request_id": request_id,
        });
        let bytes = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
        let mut response = Response::new(axum::body::Body::from(bytes));
        *response.status_mut() = self.status;
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/json; charset=utf-8"),
        );
        if let Ok(value) = header::HeaderValue::from_str(request_id) {
            response.headers_mut().insert("x-request-id", value);
        }
        response
    }
}

/// Map the runtime's typed client errors onto the HTTP error contract.
pub fn from_client_error(state: &ServerState, error: ClientError) -> ApiError {
    let sanitized = |message: String| state.sanitize_message(&message);
    match error {
        ClientError::SessionNotFound(_) => ApiError::session_not_found(),
        ClientError::Runtime(message)
        | ClientError::Rejected(message)
        | ClientError::CredentialNotAdmitted(message) => {
            ApiError::runtime_rejected(sanitized(message))
        }
        ClientError::Coded { message, .. } => ApiError::runtime_rejected(sanitized(message)),
        ClientError::RecoveryRequired(message) => ApiError::recovery_required(sanitized(message)),
        ClientError::OutcomeUnknown(message) => ApiError::outcome_unknown(sanitized(message)),
        ClientError::Unresolvable(message) => ApiError::outcome_unresolvable(sanitized(message)),
        ClientError::OwnershipConflict(message) => ApiError::ownership_conflict(sanitized(message)),
        ClientError::SteerConflict(conflict) => {
            ApiError::steer_conflict(sanitized(conflict.to_string()))
        }
    }
}

/// Unauthenticated route fallback: everything except the two probes requires a
/// valid token. This runs inside the auth middleware's next() for matched
/// routes; the fallback handler itself converts missing extensions safely.
pub fn fallback_unauthorized() -> ApiError {
    ApiError::unauthorized()
}
