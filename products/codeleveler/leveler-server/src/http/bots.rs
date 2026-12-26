//! Authenticated status reads. Never delegate a remote request to ManageBots.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, header};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use leveler_app::bot::{
    BotError,
    read::{BotCollection, BotRead},
};
use leveler_client_protocol::{
    InteractiveRuntimeClient as _, RuntimeEvent, SessionId, bot::WORKSPACE_CHANNEL,
};
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::broadcast::error::RecvError;

use super::error::ApiError;
use super::request::{AuthContext, RequestContext, validate_id};
use super::sse::SseGuard;
use super::{parse_path, respond};
use crate::auth::Scope;
use crate::config::SSE_KEEPALIVE_SECS;
use crate::state::ServerState;

#[derive(Deserialize)]
pub(super) struct ResourcePath {
    bot_id: Option<String>,
    collection: Option<String>,
    id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Page {
    #[serde(default)]
    offset: u32,
}

fn authorize(state: &ServerState, auth: &AuthContext) -> Result<(), ApiError> {
    auth.require(Scope::Read)?;
    if !state.tokens.permits_bot_reads(&auth.name, &state.workspace) {
        return Err(ApiError::forbidden(
            "Bot access requires a matching workspace grant",
        ));
    }
    Ok(())
}

async fn load(state: &Arc<ServerState>, query: BotRead, offset: u32) -> Result<Value, ApiError> {
    let state = Arc::clone(state);
    tokio::task::spawn_blocking(move || {
        let mut value = state
            .app
            .read_bot_projection(&state.workspace, &query, offset)
            .map_err(|error| match error {
                BotError::NotFound(_) => ApiError::not_found("resource not found"),
                BotError::WrongWorkspace(_) => ApiError::workspace_mismatch(),
                _ => ApiError::internal_error(),
            })?;
        sanitize_labels(&state, &mut value);
        Ok(value)
    })
    .await
    .map_err(|_| ApiError::internal_error())?
}

fn sanitize_labels(state: &ServerState, value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, field) in map {
                if matches!(key.as_str(), "name" | "title")
                    && let Value::String(text) = field
                {
                    *text = state.sanitize_message(text);
                } else {
                    sanitize_labels(state, field);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                sanitize_labels(state, item);
            }
        }
        _ => {}
    }
}

pub(super) async fn read(
    State(state): State<Arc<ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    path: Result<Path<ResourcePath>, PathRejection>,
    page: Result<Query<Page>, QueryRejection>,
) -> Response {
    respond(
        &context,
        async {
            authorize(&state, &auth)?;
            let path = parse_path(path)?;
            let Query(Page { offset }) =
                page.map_err(|_| ApiError::invalid_request("invalid Bot query"))?;
            if let Some(id) = &path.bot_id {
                validate_id(id, "bot_id")?;
            }
            if let Some(id) = &path.id {
                validate_id(id, "id")?;
            }
            let query = match (path.bot_id, path.collection.as_deref()) {
                (None, None) => BotRead::List,
                (Some(id), None) => BotRead::Get(id),
                (Some(bot_id), Some(raw)) => {
                    let collection = match raw {
                        "tasks" => BotCollection::Tasks,
                        "workers" => BotCollection::Workers,
                        "automations" => BotCollection::Automations,
                        "runs" => BotCollection::Runs,
                        _ => return Err(ApiError::not_found("resource not found")),
                    };
                    BotRead::Child {
                        bot_id,
                        collection,
                        id: path.id,
                    }
                }
                _ => return Err(ApiError::not_found("resource not found")),
            };
            if offset != 0 && matches!(query, BotRead::Get(_) | BotRead::Child { id: Some(_), .. })
            {
                return Err(ApiError::invalid_request(
                    "offset applies to collections only",
                ));
            }
            let data = load(&state, query, offset).await?;
            Ok(([(header::CACHE_CONTROL, "no-store")], Json(data)).into_response())
        }
        .await,
    )
}

pub(super) async fn events(
    State(state): State<Arc<ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    path: Result<Path<String>, PathRejection>,
) -> Response {
    respond(&context, async {
        authorize(&state, &auth)?;
        let bot_id = parse_path(path)?;
        validate_id(&bot_id, "bot_id")?;
        let guard = SseGuard::acquire(&state)?;
        let channel = SessionId::new(WORKSPACE_CHANNEL);
        let mut receiver = state.runtime.subscribe_session(&channel);
        let mut snapshot = load(&state, BotRead::Snapshot(bot_id.clone()), 0).await?;
        let body = async_stream::stream! {
            let _guard = guard;
            let mut sequence = 1u64;
            let mut tick = tokio::time::interval(Duration::from_secs(SSE_KEEPALIVE_SECS));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            tick.tick().await;
            yield Ok::<Event, Infallible>(Event::default().event("snapshot").id("1").data(snapshot.to_string()));
            loop {
                // The shared channel is only a wake-up. Never forward a reply,
                // lag count or even an unchanged notification across workspaces.
                let keepalive = tokio::select! {
                    _ = state.shutdown.cancelled() => break,
                    _ = tick.tick() => true,
                    result = receiver.recv() => match result {
                        Ok(RuntimeEvent::BotProjectionChanged { session_id }) if session_id == channel => false,
                        Err(RecvError::Lagged(_)) => false,
                        Err(RecvError::Closed) => break,
                        _ => continue,
                    }
                };
                let Ok(next) = load(&state, BotRead::Snapshot(bot_id.clone()), 0).await else {
                    break;
                };
                if next != snapshot {
                    snapshot = next;
                    sequence += 1;
                    yield Ok(Event::default().event("snapshot").id(sequence.to_string()).data(snapshot.to_string()));
                } else if keepalive {
                    yield Ok(Event::default().comment("keepalive"));
                }
            }
        };
        let mut response = Sse::new(body).into_response();
        response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response.headers_mut().insert("x-accel-buffering", HeaderValue::from_static("no"));
        Ok(response)
    }.await)
}
