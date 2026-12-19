//! Thin terminal adapters over the same generic Host protocol.

use std::path::PathBuf;

use leveler_core::SessionId;
#[cfg(unix)]
use leveler_engine_core::host::HostClient;
use leveler_engine_core::{
    envelope::{EventEnvelope, EventPayload, MechanicalEvent},
    host::{CommandRequest, HostError, HostHandler},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Control {
    Probe,
    Command {
        request: CommandRequest,
    },
    Snapshot {
        session: SessionId,
    },
    Events {
        session: SessionId,
        after: i64,
        limit: u32,
    },
    Next {
        session: SessionId,
        after: i64,
    },
}

pub struct Settings {
    pub root: PathBuf,
    pub product: String,
    pub hold_ack: bool,
}

impl Settings {
    pub fn parse() -> Result<Self, HostError> {
        let mut args = std::env::args_os().skip(1);
        let root = PathBuf::from(args.next().ok_or(HostError::InvalidRequest)?);
        let product = args
            .next()
            .and_then(|arg| arg.into_string().ok())
            .ok_or(HostError::InvalidRequest)?;
        let hold_ack = match args.next() {
            None => false,
            Some(flag) if flag == "--hold-publication-ack" => true,
            _ => return Err(HostError::InvalidRequest),
        };
        if args.next().is_some()
            || !root.is_absolute()
            || product.is_empty()
            || product.len() > 40
            || !product
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(HostError::InvalidRequest);
        }
        Ok(Self {
            root,
            product,
            hold_ack,
        })
    }

    pub fn state(&self) -> PathBuf {
        self.root.join("state").join(&self.product)
    }
}

fn event_json(event: EventEnvelope) -> Value {
    let payload = match event.payload {
        EventPayload::Mechanical(MechanicalEvent::TurnStarted { turn_id }) => {
            json!({"type":"turn_started", "turn_id":turn_id})
        }
        EventPayload::Mechanical(MechanicalEvent::TurnFinished { turn_id, outcome }) => {
            json!({"type":"turn_finished", "turn_id":turn_id, "outcome":outcome})
        }
        EventPayload::Mechanical(MechanicalEvent::TaskFinished { outcome }) => {
            json!({"type":"task_finished", "outcome":outcome})
        }
        EventPayload::Mechanical(MechanicalEvent::TaskCancelRequested {
            task_id,
            turn_id,
            boot_id,
            owner_epoch,
        }) => {
            json!({"type":"cancel_requested", "task_id":task_id, "turn_id":turn_id, "boot_id":boot_id, "owner_epoch":owner_epoch})
        }
        EventPayload::Domain(domain) => json!({"type":"domain", "event":domain}),
    };
    json!({"id":event.id, "session_id":event.session_id, "turn_id":event.turn_id,
           "sequence":event.sequence, "payload":payload, "created_at":event.created_at})
}

pub async fn embedded(host: &dyn HostHandler, control: Control) -> Result<Value, HostError> {
    match control {
        Control::Probe => Ok(json!({"transport":"embedded"})),
        Control::Command { request } => Ok(json!(host.command(request).await?)),
        Control::Snapshot { session } => Ok(json!(host.snapshot(&session).await?)),
        Control::Events {
            session,
            after,
            limit,
        } => {
            let rows = host.event_rows(&session, after, limit).await?;
            let records = rows
                .iter()
                .map(|row| EventEnvelope::decode(row).map(event_json))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| HostError::Persistence)?;
            Ok(json!(records))
        }
        Control::Next { session, after } => {
            let rows = host.event_rows(&session, after, 1).await?;
            let first = rows.first().ok_or(HostError::Timeout)?;
            Ok(event_json(
                EventEnvelope::decode(first).map_err(|_| HostError::Persistence)?,
            ))
        }
    }
}

#[cfg(unix)]
pub async fn remote(host: &HostClient, control: Control) -> Result<Value, HostError> {
    match control {
        Control::Probe => Ok(json!({"transport":"local_ipc", "capabilities":host.capabilities()})),
        Control::Command { request } => Ok(json!(host.command(request).await?)),
        Control::Snapshot { session } => Ok(json!(host.snapshot(&session).await?)),
        Control::Events {
            session,
            after,
            limit,
        } => Ok(json!(
            host.events(&session, after, limit)
                .await?
                .into_iter()
                .map(event_json)
                .collect::<Vec<_>>()
        )),
        Control::Next { session, after } => {
            let mut subscription = host.subscribe(&session, after);
            let event =
                tokio::time::timeout(std::time::Duration::from_secs(6), subscription.next())
                    .await
                    .map_err(|_| HostError::Timeout)??;
            Ok(event_json(event))
        }
    }
}

pub async fn json_lines(
    mut handle: impl AsyncFnMut(Control) -> Result<Value, HostError>,
) -> Result<(), std::io::Error> {
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    let mut output = tokio::io::stdout();
    while let Some(line) = input.next_line().await? {
        let result = match serde_json::from_str(&line) {
            Ok(request) => handle(request).await,
            Err(_) => Err(HostError::InvalidRequest),
        };
        let mut payload = serde_json::to_vec(&result).map_err(std::io::Error::other)?;
        payload.push(b'\n');
        output.write_all(&payload).await?;
        output.flush().await?;
    }
    Ok(())
}
