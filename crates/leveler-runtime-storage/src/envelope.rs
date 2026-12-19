//! Typed event payloads for the generic persistent engine.
//!
//! Storage supplies the record identity, format version and per-session
//! position. The payload carries causal links and either a closed mechanical
//! fact or domain data that only the domain may interpret.

use crate::{EVENT_SCHEMA_VERSION, EventRecord};
use leveler_core::{BootId, EventId, OwnerEpoch, SessionId, TaskId, Timestamp, TurnId};
use leveler_lifecycle::{SessionStatus, TaskOutcome, TurnOutcome};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
/// Decoded event with authoritative storage metadata.
pub struct EventEnvelope {
    /// Persistent identity assigned on append.
    pub id: EventId,
    /// Session that owns this event.
    pub session_id: SessionId,
    /// Turn to which the event belongs.
    pub turn_id: Option<TurnId>,
    /// Gapless position within the session.
    pub sequence: i64,
    /// Observation time, independent of sequence.
    pub created_at: Timestamp,
    /// Version of the row codec.
    pub schema_version: i64,
    /// Event that caused this one.
    pub causation_id: Option<EventId>,
    /// Root event of the related operation.
    pub correlation_id: Option<EventId>,
    /// Typed content of the event.
    pub payload: EventPayload,
    /// Projection written atomically with a task terminal.
    pub terminal: Option<TaskTerminalMetadata>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// One event, classified before it can affect the runtime.
pub enum EventPayload {
    /// Strictly decoded lifecycle fact.
    Mechanical(MechanicalEvent),
    /// Opaque domain fact with a versioned namespace.
    Domain(DomainEvent),
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// Lifecycle facts understood by every consumer.
pub enum MechanicalEvent {
    /// Admission written to the turn log.
    TurnStarted {
        /// Turn to which the event belongs.
        turn_id: TurnId,
    },
    /// Settled execution window.
    TurnFinished {
        /// Turn to which the event belongs.
        turn_id: TurnId,
        /// Mechanical result of execution.
        outcome: TurnOutcome,
    },
    /// Task settlement for one ownership generation.
    TaskFinished {
        /// Mechanical result of execution.
        outcome: TaskOutcome,
    },
    /// Durable cancellation bound to the current owner.
    TaskCancelRequested {
        /// Task that the epoch fences.
        task_id: TaskId,
        /// Turn to which the event belongs.
        turn_id: TurnId,
        /// Boot that owned the running turn.
        boot_id: BootId,
        /// Ownership generation that committed the fact.
        owner_epoch: OwnerEpoch,
    },
}

/// A domain-owned schema identified by namespace, event name and version.
///
/// A reader without the schema can still project or preserve the object. The
/// generic reducer never interprets fields in this object as mechanical facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DomainEvent {
    /// Domain responsible for interpreting the data.
    pub namespace: String,
    /// Event type within its namespace.
    pub name: String,
    /// Positive domain schema version.
    pub version: u32,
    /// Fields interpreted by the domain codec.
    pub payload: Map<String, Value>,
}

/// Ownership and session projection attached by the terminal transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskTerminalMetadata {
    /// Task that the epoch fences.
    pub task_id: TaskId,
    /// Ownership generation that committed the fact.
    pub owner_epoch: OwnerEpoch,
    /// Session status committed by the terminal transaction.
    pub status: SessionStatus,
}

/// Codec errors deliberately omit raw payload values, including unrecognized
/// enum spellings and unknown field names that may contain sensitive text.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum EnvelopeError {
    /// Unsupported event schema version.
    #[error("unsupported event schema version {0}")]
    UnsupportedVersion(i64),
    /// Invalid event record identity.
    #[error("invalid event record identity")]
    InvalidIdentity,
    /// Invalid event sequence.
    #[error("invalid event sequence {0}")]
    InvalidSequence(i64),
    /// Invalid event timestamp.
    #[error("invalid event timestamp")]
    InvalidTimestamp,
    /// Invalid event payload.
    #[error("invalid event payload")]
    InvalidPayload,
    /// Event type column disagrees with payload.
    #[error("event type column disagrees with payload")]
    TypeMismatch,
    /// Event turn disagrees with record identity.
    #[error("event turn disagrees with record identity")]
    TurnMismatch,
    /// Invalid event link.
    #[error("invalid event link")]
    InvalidLink,
    /// Invalid task cancellation owner epoch.
    #[error("invalid task cancellation owner epoch")]
    InvalidEpoch,
    /// Invalid task terminal projection.
    #[error("invalid task terminal projection")]
    InvalidTerminalProjection,
    /// Invalid domain event schema identity.
    #[error("invalid domain event schema identity")]
    InvalidDomainSchema,
}

impl EventEnvelope {
    /// Decode a persisted generic event. Existing mixed Coding events are
    /// decoded by the Coding adapter, which owns its legacy wire vocabulary.
    pub fn decode(row: &EventRecord) -> Result<Self, EnvelopeError> {
        if row.schema_version != EVENT_SCHEMA_VERSION {
            return Err(EnvelopeError::UnsupportedVersion(row.schema_version));
        }
        if row.id.trim().is_empty()
            || row.session_id.trim().is_empty()
            || row
                .turn_id
                .as_deref()
                .is_some_and(|id| id.trim().is_empty())
        {
            return Err(EnvelopeError::InvalidIdentity);
        }
        if row.sequence < 1 {
            return Err(EnvelopeError::InvalidSequence(row.sequence));
        }
        let created_at = row
            .created_at
            .parse()
            .map_err(|_| EnvelopeError::InvalidTimestamp)?;
        let wire: WireEvent =
            serde_json::from_str(&row.payload).map_err(|_| EnvelopeError::InvalidPayload)?;
        if wire.tag() != row.event_type {
            return Err(EnvelopeError::TypeMismatch);
        }
        let terminal = wire.terminal_metadata()?;
        let (payload, causation_id, correlation_id) = wire.into_parts();
        let turn_id = row.turn_id.as_deref().map(TurnId::from);
        if let EventPayload::Mechanical(event) = &payload
            && event.turn_id() != turn_id.as_ref()
        {
            return Err(EnvelopeError::TurnMismatch);
        }
        validate_links(causation_id.as_ref(), correlation_id.as_ref())?;
        if causation_id
            .as_ref()
            .is_some_and(|id| id.as_str() == row.id)
        {
            return Err(EnvelopeError::InvalidLink);
        }
        payload.validate()?;

        Ok(Self {
            id: EventId::from(row.id.as_str()),
            session_id: SessionId::from(row.session_id.as_str()),
            turn_id,
            sequence: row.sequence,
            created_at,
            schema_version: row.schema_version,
            causation_id,
            correlation_id,
            payload,
            terminal,
        })
    }
}

impl EventPayload {
    /// Encode only what a caller may append. EventStore assigns the identity,
    /// sequence and row schema version and supplies them through EventRecord.
    pub fn encode(
        &self,
        causation_id: Option<&EventId>,
        correlation_id: Option<&EventId>,
    ) -> Result<(&'static str, String), EnvelopeError> {
        validate_links(causation_id, correlation_id)?;
        self.validate()?;
        let wire = match self {
            Self::Mechanical(MechanicalEvent::TurnStarted { turn_id }) => {
                WireEvent::TurnStarted(Body::new(
                    TurnStarted {
                        turn_id: turn_id.clone(),
                    },
                    causation_id,
                    correlation_id,
                ))
            }
            Self::Mechanical(MechanicalEvent::TurnFinished { turn_id, outcome }) => {
                WireEvent::TurnFinished(Body::new(
                    TurnFinished {
                        turn_id: turn_id.clone(),
                        outcome: *outcome,
                    },
                    causation_id,
                    correlation_id,
                ))
            }
            Self::Mechanical(MechanicalEvent::TaskFinished { outcome }) => {
                WireEvent::TaskFinished(TaskTerminalBody {
                    payload: TaskFinished { outcome: *outcome },
                    causation_id: causation_id.cloned(),
                    correlation_id: correlation_id.cloned(),
                    task_id: None,
                    owner_epoch: None,
                    projection: None,
                })
            }
            Self::Mechanical(MechanicalEvent::TaskCancelRequested {
                task_id,
                turn_id,
                boot_id,
                owner_epoch,
            }) => WireEvent::TaskCancelRequested(Body::new(
                TaskCancelRequested {
                    task_id: task_id.clone(),
                    turn_id: turn_id.clone(),
                    boot_id: boot_id.clone(),
                    owner_epoch: *owner_epoch,
                },
                causation_id,
                correlation_id,
            )),
            Self::Domain(event) => {
                WireEvent::DomainEvent(Body::new(event.clone(), causation_id, correlation_id))
            }
        };
        let encoded = serde_json::to_string(&wire).map_err(|_| EnvelopeError::InvalidPayload)?;
        Ok((wire.tag(), encoded))
    }

    fn validate(&self) -> Result<(), EnvelopeError> {
        match self {
            Self::Mechanical(event) => {
                if event
                    .turn_id()
                    .is_some_and(|id| id.as_str().trim().is_empty())
                {
                    return Err(EnvelopeError::InvalidIdentity);
                }
                if let MechanicalEvent::TaskCancelRequested {
                    task_id,
                    boot_id,
                    owner_epoch,
                    ..
                } = event
                {
                    if task_id.as_str().trim().is_empty() || boot_id.as_str().trim().is_empty() {
                        return Err(EnvelopeError::InvalidIdentity);
                    }
                    validate_epoch(*owner_epoch)?;
                }
            }
            Self::Domain(event) => {
                if event.version == 0
                    || !event.namespace.split('.').all(is_domain_component)
                    || !is_domain_component(&event.name)
                {
                    return Err(EnvelopeError::InvalidDomainSchema);
                }
            }
        }
        Ok(())
    }
}

impl MechanicalEvent {
    fn turn_id(&self) -> Option<&TurnId> {
        match self {
            Self::TurnStarted { turn_id }
            | Self::TurnFinished { turn_id, .. }
            | Self::TaskCancelRequested { turn_id, .. } => Some(turn_id),
            Self::TaskFinished { .. } => None,
        }
    }
}

fn is_domain_component(component: &str) -> bool {
    let mut bytes = component.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

fn validate_epoch(epoch: OwnerEpoch) -> Result<(), EnvelopeError> {
    if epoch == OwnerEpoch::UNOWNED || i64::try_from(epoch.get()).is_err() {
        return Err(EnvelopeError::InvalidEpoch);
    }
    Ok(())
}

fn validate_links(
    causation_id: Option<&EventId>,
    correlation_id: Option<&EventId>,
) -> Result<(), EnvelopeError> {
    if [causation_id, correlation_id]
        .into_iter()
        .flatten()
        .any(|id| id.as_str().trim().is_empty())
    {
        return Err(EnvelopeError::InvalidLink);
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireEvent {
    TurnStarted(Body<TurnStarted>),
    TurnFinished(Body<TurnFinished>),
    TaskFinished(TaskTerminalBody),
    TaskCancelRequested(Body<TaskCancelRequested>),
    DomainEvent(Body<DomainEvent>),
}

type EventParts = (EventPayload, Option<EventId>, Option<EventId>);

impl WireEvent {
    fn tag(&self) -> &'static str {
        match self {
            Self::TurnStarted(_) => "turn_started",
            Self::TurnFinished(_) => "turn_finished",
            Self::TaskFinished(_) => "task_finished",
            Self::TaskCancelRequested(_) => "task_cancel_requested",
            Self::DomainEvent(_) => "domain_event",
        }
    }

    fn terminal_metadata(&self) -> Result<Option<TaskTerminalMetadata>, EnvelopeError> {
        let Self::TaskFinished(body) = self else {
            return Ok(None);
        };
        match (&body.task_id, body.owner_epoch, &body.projection) {
            (None, None, None) => Ok(None),
            (Some(task_id), Some(owner_epoch), Some(projection)) => {
                if task_id.as_str().trim().is_empty() {
                    return Err(EnvelopeError::InvalidIdentity);
                }
                validate_epoch(owner_epoch)?;
                if projection.outcome != body.payload.outcome {
                    return Err(EnvelopeError::InvalidTerminalProjection);
                }
                Ok(Some(TaskTerminalMetadata {
                    task_id: task_id.clone(),
                    owner_epoch,
                    status: projection.status,
                }))
            }
            _ => Err(EnvelopeError::InvalidTerminalProjection),
        }
    }

    fn into_parts(self) -> EventParts {
        use MechanicalEvent::{TaskCancelRequested, TaskFinished, TurnFinished, TurnStarted};

        match self {
            Self::TurnStarted(body) => body.into_parts(|row| {
                EventPayload::Mechanical(TurnStarted {
                    turn_id: row.turn_id,
                })
            }),
            Self::TurnFinished(body) => body.into_parts(|row| {
                EventPayload::Mechanical(TurnFinished {
                    turn_id: row.turn_id,
                    outcome: row.outcome,
                })
            }),
            Self::TaskFinished(body) => (
                EventPayload::Mechanical(TaskFinished {
                    outcome: body.payload.outcome,
                }),
                body.causation_id,
                body.correlation_id,
            ),
            Self::TaskCancelRequested(body) => body.into_parts(|row| {
                EventPayload::Mechanical(TaskCancelRequested {
                    task_id: row.task_id,
                    turn_id: row.turn_id,
                    boot_id: row.boot_id,
                    owner_epoch: row.owner_epoch,
                })
            }),
            Self::DomainEvent(body) => body.into_parts(EventPayload::Domain),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Body<T> {
    payload: T,
    #[serde(skip_serializing_if = "Option::is_none")]
    causation_id: Option<EventId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    correlation_id: Option<EventId>,
}

impl<T> Body<T> {
    fn new(payload: T, causation_id: Option<&EventId>, correlation_id: Option<&EventId>) -> Self {
        Self {
            payload,
            causation_id: causation_id.cloned(),
            correlation_id: correlation_id.cloned(),
        }
    }

    fn into_parts(self, event: impl FnOnce(T) -> EventPayload) -> EventParts {
        (event(self.payload), self.causation_id, self.correlation_id)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TurnStarted {
    turn_id: TurnId,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TurnFinished {
    turn_id: TurnId,
    outcome: TurnOutcome,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskFinished {
    outcome: TaskOutcome,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskTerminalBody {
    payload: TaskFinished,
    #[serde(skip_serializing_if = "Option::is_none")]
    causation_id: Option<EventId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    correlation_id: Option<EventId>,
    #[serde(rename = "_terminal_task_id", skip_serializing_if = "Option::is_none")]
    task_id: Option<TaskId>,
    #[serde(
        rename = "_terminal_owner_epoch",
        skip_serializing_if = "Option::is_none"
    )]
    owner_epoch: Option<OwnerEpoch>,
    #[serde(
        rename = "_terminal_projection",
        skip_serializing_if = "Option::is_none"
    )]
    projection: Option<TerminalProjection>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TerminalProjection {
    outcome: TaskOutcome,
    status: SessionStatus,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskCancelRequested {
    task_id: TaskId,
    turn_id: TurnId,
    boot_id: BootId,
    owner_epoch: OwnerEpoch,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(event_type: &str, payload: &str, turn_id: Option<&str>) -> EventRecord {
        EventRecord {
            id: "event-7".into(),
            session_id: "session".into(),
            turn_id: turn_id.map(str::to_owned),
            sequence: 7,
            event_type: event_type.into(),
            payload: payload.into(),
            created_at: "2026-12-19T00:00:00Z".into(),
            schema_version: EVENT_SCHEMA_VERSION,
        }
    }

    #[test]
    fn round_trip_preserves_storage_identity_sequence_and_event_links() {
        let start = EventPayload::Mechanical(MechanicalEvent::TurnStarted {
            turn_id: "turn".into(),
        });
        let finish = EventPayload::Mechanical(MechanicalEvent::TurnFinished {
            turn_id: "turn".into(),
            outcome: TurnOutcome::Interrupted,
        });
        let cause = EventId::new("event-6");
        // The first event in a correlated run can name itself as its root.
        let correlation = EventId::new("event-7");
        let (tag, payload) = start.encode(None, Some(&correlation)).unwrap();
        let started = EventEnvelope::decode(&row(tag, &payload, Some("turn"))).unwrap();
        assert_eq!(started.payload, start);
        assert_eq!(started.correlation_id, Some(correlation.clone()));
        assert!(started.causation_id.is_none());

        let (tag, payload) = finish.encode(Some(&cause), Some(&correlation)).unwrap();
        assert_eq!(tag, "turn_finished");
        let envelope = EventEnvelope::decode(&row(tag, &payload, Some("turn"))).unwrap();
        assert_eq!(envelope.id, "event-7".into());
        assert_eq!(envelope.session_id, "session".into());
        assert_eq!(envelope.turn_id, Some("turn".into()));
        assert_eq!(envelope.sequence, 7);
        assert_eq!(envelope.schema_version, EVENT_SCHEMA_VERSION);
        assert_eq!(
            envelope.created_at.to_rfc3339(),
            "2026-12-19T00:00:00+00:00"
        );
        assert_eq!(envelope.causation_id, Some(cause));
        assert_eq!(envelope.correlation_id, Some(correlation));
        assert_eq!(envelope.payload, finish);
    }

    #[test]
    fn mechanical_payloads_fail_closed_and_redact_invalid_values() {
        let examples = [
            r#"{"type":"turn_finished","payload":{"turn_id":"turn"}}"#,
            r#"{"type":"turn_finished","payload":{"turn_id":"turn","outcome":"sensitive-unknown"}}"#,
            r#"{"type":"turn_finished","payload":{"turn_id":"turn","outcome":"failed","outcome":"completed"}}"#,
            r#"{"type":"turn_finished","payload":{"turn_id":"turn","outcome":"failed","extra":true}}"#,
            r#"{"type":"turn_finished","payload":{"turn_id":"turn","outcome":"failed"},"extra":"sensitive-unknown"}"#,
            r#"{"type":"unexpected_mechanical","payload":{}}"#,
        ];
        for payload in examples {
            let error =
                EventEnvelope::decode(&row("turn_finished", payload, Some("turn"))).unwrap_err();
            assert_eq!(error, EnvelopeError::InvalidPayload, "{payload}");
            assert!(!error.to_string().contains("sensitive-unknown"));
        }
    }

    #[test]
    fn record_metadata_and_payload_have_to_agree() {
        let payload = r#"{"type":"turn_started","payload":{"turn_id":"turn"}}"#;
        assert_eq!(
            EventEnvelope::decode(&row("turn_finished", payload, Some("turn"))),
            Err(EnvelopeError::TypeMismatch)
        );
        assert_eq!(
            EventEnvelope::decode(&row("turn_started", payload, Some("other-turn"))),
            Err(EnvelopeError::TurnMismatch)
        );
        let mut record = row("turn_started", payload, Some("turn"));
        record.schema_version += 1;
        assert_eq!(
            EventEnvelope::decode(&record),
            Err(EnvelopeError::UnsupportedVersion(record.schema_version))
        );
        record.schema_version = EVENT_SCHEMA_VERSION;
        record.sequence = 0;
        assert_eq!(
            EventEnvelope::decode(&record),
            Err(EnvelopeError::InvalidSequence(0))
        );

        let self_cause =
            r#"{"type":"turn_started","causation_id":"event-7","payload":{"turn_id":"turn"}}"#;
        assert_eq!(
            EventEnvelope::decode(&row("turn_started", self_cause, Some("turn"))),
            Err(EnvelopeError::InvalidLink)
        );
    }

    #[test]
    fn cancellation_and_terminal_match_the_storage_payloads() {
        let cancel = r#"{"type":"task_cancel_requested","payload":{"task_id":"task","owner_epoch":2,"boot_id":"boot","turn_id":"turn"}}"#;
        let envelope =
            EventEnvelope::decode(&row("task_cancel_requested", cancel, Some("turn"))).unwrap();
        assert_eq!(
            envelope.payload,
            EventPayload::Mechanical(MechanicalEvent::TaskCancelRequested {
                task_id: "task".into(),
                turn_id: "turn".into(),
                boot_id: "boot".into(),
                owner_epoch: OwnerEpoch::new(2),
            })
        );
        assert!(envelope.causation_id.is_none());
        let (tag, encoded) = envelope.payload.encode(None, None).unwrap();
        assert_eq!(tag, "task_cancel_requested");
        assert_eq!(
            serde_json::from_str::<Value>(&encoded).unwrap(),
            serde_json::from_str::<Value>(cancel).unwrap()
        );

        let terminal = r#"{"type":"task_finished","payload":{"outcome":"cancelled"},"_terminal_task_id":"task","_terminal_owner_epoch":2,"_terminal_projection":{"outcome":"cancelled","status":"cancelled"}}"#;
        let finished = EventEnvelope::decode(&row("task_finished", terminal, None)).unwrap();
        assert_eq!(
            finished.payload,
            EventPayload::Mechanical(MechanicalEvent::TaskFinished {
                outcome: TaskOutcome::Cancelled,
            })
        );
        assert_eq!(
            finished.terminal,
            Some(TaskTerminalMetadata {
                task_id: "task".into(),
                owner_epoch: OwnerEpoch::new(2),
                status: SessionStatus::Cancelled,
            })
        );
        assert_eq!(
            EventEnvelope::decode(&row(
                "task_finished",
                &terminal.replacen("cancelled", "completed", 1),
                None
            )),
            Err(EnvelopeError::InvalidTerminalProjection)
        );
        assert_eq!(
            EventEnvelope::decode(&row(
                "task_finished",
                &terminal.replace(r#""_terminal_owner_epoch":2,"#, ""),
                None
            )),
            Err(EnvelopeError::InvalidTerminalProjection)
        );
        assert_eq!(
            EventEnvelope::decode(&row(
                "task_cancel_requested",
                &cancel.replace(r#""owner_epoch":2"#, r#""owner_epoch":0"#),
                Some("turn")
            )),
            Err(EnvelopeError::InvalidEpoch)
        );
    }

    #[test]
    fn unknown_namespaced_event_keeps_domain_data_opaque() {
        let fields = json!({"outcome":"completed","nested":{"items":[1,2]}});
        let domain = DomainEvent {
            namespace: "sales.forecast".into(),
            name: "quarter_closed".into(),
            version: 27,
            payload: fields.as_object().unwrap().clone(),
        };
        let event = EventPayload::Domain(domain.clone());
        let (tag, payload) = event.encode(None, None).unwrap();
        assert_eq!(tag, "domain_event");
        assert_eq!(
            EventEnvelope::decode(&row(tag, &payload, None))
                .unwrap()
                .payload,
            event
        );
        assert_eq!(
            EventPayload::Domain(DomainEvent {
                version: 0,
                ..domain
            })
            .encode(None, None),
            Err(EnvelopeError::InvalidDomainSchema)
        );
    }
}
