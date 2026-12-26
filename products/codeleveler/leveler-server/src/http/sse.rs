//! Session event stream (SSE): subscribe first, snapshot second, then forward.

use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Extension;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, header};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use leveler_client_protocol::{InteractiveRuntimeClient as _, RuntimeEvent, SessionId};
use serde_json::json;
use tokio::sync::broadcast;

use crate::auth::Scope;
use crate::config::{MAX_SSE_CONNECTIONS, SSE_KEEPALIVE_SECS};
use crate::state::ServerState;

use super::error::{ApiError, from_client_error};
use super::request::{AuthContext, RequestContext, validate_id};
use super::{parse_path, respond, sanitize_value};

#[derive(Debug, serde::Deserialize)]
pub struct SessionPath {
    pub session_id: String,
}

pub struct SseGuard {
    state: Arc<ServerState>,
}

impl SseGuard {
    pub(super) fn acquire(state: &Arc<ServerState>) -> Result<Self, ApiError> {
        state
            .sse_active
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |current| {
                (current < MAX_SSE_CONNECTIONS).then_some(current + 1)
            })
            .map_err(|_| ApiError::at_capacity())?;
        Ok(Self {
            state: Arc::clone(state),
        })
    }
}

impl Drop for SseGuard {
    fn drop(&mut self) {
        self.state.sse_active.fetch_sub(1, Ordering::SeqCst);
    }
}

pub async fn session_events(
    State(state): State<Arc<ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    path: Result<Path<SessionPath>, PathRejection>,
) -> Response {
    let respond_context = context.clone();
    let _ = context;
    respond(&respond_context, events_inner(state, auth, path).await)
}

async fn events_inner(
    state: Arc<ServerState>,
    auth: AuthContext,
    path: Result<Path<SessionPath>, PathRejection>,
) -> Result<Response, ApiError> {
    auth.require(Scope::Read)?;
    let path = parse_path(path)?;
    validate_id(&path.session_id, "session_id")?;

    if path.session_id == leveler_client_protocol::bot::WORKSPACE_CHANNEL {
        return Err(ApiError::session_not_found());
    }
    let guard = SseGuard::acquire(&state)?;
    let session_id = SessionId::new(path.session_id);
    // Subscribe BEFORE snapshot so no event between snapshot and subscription
    // can be lost; the snapshot remains the authoritative first frame.
    let mut receiver = state.runtime.subscribe_session(&session_id);
    let snapshot = state
        .runtime
        .snapshot(&session_id)
        .await
        .map_err(|error| from_client_error(&state, error))?;
    let last_sequence = snapshot.last_sequence;
    let mut snapshot_value =
        serde_json::to_value(&snapshot).map_err(|_| ApiError::internal_error())?;
    sanitize_value(&mut snapshot_value);
    let snapshot_json =
        serde_json::to_string(&snapshot_value).map_err(|_| ApiError::internal_error())?;

    let shutdown = state.shutdown.clone();
    let body = async_stream::stream! {
        let _guard = guard;
        let mut sequence: u64 = 1;
        yield Ok::<Event, Infallible>(
            Event::default()
                .event("snapshot")
                .id(sequence.to_string())
                .data(snapshot_json),
        );
        let mut keepalive = tokio::time::interval(Duration::from_secs(SSE_KEEPALIVE_SECS));
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        keepalive.tick().await;
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => {
                    break;
                }
                _ = keepalive.tick() => {
                    yield Ok(Event::default().comment("keepalive"));
                }
                received = receiver.recv() => {
                    match received {
                        // Management replies belong to the trusted local caller.
                        Ok(RuntimeEvent::BotManaged { .. } | RuntimeEvent::BotProjectionChanged { .. }) => continue,
                        Ok(event) => {
                            let mut value = match serde_json::to_value(&event) {
                                Ok(value) => value,
                                Err(_) => continue,
                            };
                            sanitize_value(&mut value);
                            let payload = match serde_json::to_string(&value) {
                                Ok(payload) => payload,
                                Err(_) => continue,
                            };
                            sequence += 1;
                            yield Ok(Event::default()
                                .event("runtime_event")
                                .id(sequence.to_string())
                                .data(payload));
                        }
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            sequence += 1;
                            let payload = json!({
                                "reason": "lagged",
                                "skipped": skipped,
                                "last_sequence": last_sequence,
                            })
                            .to_string();
                            yield Ok(Event::default()
                                .event("resync_required")
                                .id(sequence.to_string())
                                .data(payload));
                            break;
                        }
                        Err(broadcast::error::RecvError::Closed) => {
                            break;
                        }
                    }
                }
            }
        }
    };

    let mut response = Sse::new(body).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    Ok(response)
}
