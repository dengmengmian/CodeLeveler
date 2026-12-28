//! Protocol versioning and the wire envelope (M6).
//!
//! In-process and local-socket clients use the same validation boundary as a
//! future cloud transport: a top-level version so an old client and a new runtime
//! (or vice-versa) fail loudly on an incompatible **major** rather than
//! mis-parsing. Minor bumps are additive (new event variants, new optional
//! fields) and stay compatible — existing golden fixtures keep deserializing.

use serde::{Deserialize, Serialize};

/// The protocol version this build speaks. Bump `minor` for additive changes,
/// `major` for a breaking wire change.
pub const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion {
    major: 1,
    // 1.18: expose completed goals with incomplete verification (additive event).
    // 1.19: structured diagnostics query/answer (additive command + event).
    // 1.20: MCP management + settings projection (additive commands/events).
    // 1.21: structured startup recovery on the session snapshot (additive field).
    // 1.22: runtime link failures + the runtime's own protocol/capabilities in
    //       RuntimeInfo (additive event and fields).
    // 1.23: ApprovalDecision names its owning session. This is a required
    //       field on one existing command, so a 1.22 client is refused when it
    //       tries to answer an approval (it can still use every other command).
    //       The envelope major stays 1 so an idle or draining older runtime
    //       remains discoverable for a handover.
    // 1.24: FetchSessionAttachment adds a session-scoped read. The original
    //       digest-only request is reserved for trusted local management.
    // 1.25: MindSpace Knowledge Space typed queries/actions/events (additive).
    // 1.26: MindSpace R4 asset import/preview/search/forget/proposal typed
    //       commands and events (additive).
    // 1.27: MindSpace R4.1 model-native vision/OCR typed commands, asset
    //       detail/action fields, and live analysis update event (additive).
    // 1.28: Bot optional Group business budget (explicit set/clear), task
    //       budget recovery, controlled Worker delivery, structured
    //       verification acceptance and additive task/worker projections.
    // 1.29: Bot workspace decoupling: global Bot/Group identity, optional
    //       default workspace, explicit session placement, fixed execution
    //       targets and source-scoped projections.
    // 1.30: Bot capability parity: Bot config carries only model, optional
    //       default workspace and permission_mode. Capability allowlists
    //       (tools, Skills, MCP, knowledge prefixes) were removed; their
    //       input fields are rejected (deny_unknown_fields) rather than
    //       silently ignored, and a Bot reuses the ordinary Agent registry.
    //
    // Minor bumps are normally additive per-message changes, not envelope
    // changes: a peer that does not know an event variant skips it. 1.23 is
    // the documented exception (one command gained a required field). The
    // envelope major is
    // what the runtime handover uses to recognise a peer at all, so it stays 1:
    // a major bump here would make every older runtime undiscoverable, and the
    // lifecycle contract (an idle previous generation may be atomically
    // retired, a busy one is deferred) could never be applied across the
    // upgrade it exists for.
    minor: 30,
};

/// Features this build announces on every envelope it writes.
pub const CURRENT_CAPABILITIES: [ProtocolCapability; 4] = [
    ProtocolCapability::OptionalWorkspace,
    ProtocolCapability::ToolExecutionTiming,
    ProtocolCapability::BotWorkspaceDecoupling,
    ProtocolCapability::BotCapabilityParity,
];

/// The capability list a peer of this build carries. Kept as one function so
/// the envelope and the identity a runtime reports in `RuntimeInfo` cannot
/// drift.
pub fn current_capabilities() -> Vec<ProtocolCapability> {
    CURRENT_CAPABILITIES.to_vec()
}

/// Features explicitly supported by the peer. Absence means a legacy peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ProtocolCapability {
    OptionalWorkspace,
    ToolExecutionTiming,
    BotWorkspaceDecoupling,
    BotCapabilityParity,
    #[serde(other)]
    Unknown,
}

/// A semantic-ish protocol version. Same `major` = compatible; `minor` is
/// forward/backward compatible within a major.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ProtocolVersion {
    pub major: u16,
    pub minor: u16,
}

impl ProtocolVersion {
    pub const fn current() -> Self {
        PROTOCOL_VERSION
    }

    /// Whether this build can understand a peer speaking `other`.
    pub fn is_compatible_with(self, other: ProtocolVersion) -> bool {
        self.major == other.major
    }
}

/// Errors decoding a protocol envelope.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    #[error("incompatible protocol major version: peer speaks {got}, this build speaks {ours}")]
    IncompatibleMajor { got: u16, ours: u16 },
}

/// A versioned wire envelope around any protocol body (command, event, or
/// snapshot). Local command issuance and future remote transports both validate
/// this envelope before dispatch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ProtocolEnvelope<T> {
    pub protocol: ProtocolVersion,
    pub body: T,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<ProtocolCapability>,
}

impl<T> ProtocolEnvelope<T> {
    /// Wrap a body with this build's protocol version.
    pub fn wrap(body: T) -> Self {
        Self {
            protocol: PROTOCOL_VERSION,
            body,
            capabilities: current_capabilities(),
        }
    }

    /// Take the body, rejecting a peer whose major version this build cannot
    /// understand — never mis-parse across a breaking boundary.
    pub fn into_body(self) -> Result<T, ProtocolError> {
        if !PROTOCOL_VERSION.is_compatible_with(self.protocol) {
            return Err(ProtocolError::IncompatibleMajor {
                got: self.protocol.major,
                ours: PROTOCOL_VERSION.major,
            });
        }
        Ok(self.body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClientCommand;

    #[test]
    fn same_major_is_compatible_across_minor() {
        assert!(PROTOCOL_VERSION.is_compatible_with(ProtocolVersion {
            major: 1,
            minor: 99
        }));
        assert!(!PROTOCOL_VERSION.is_compatible_with(ProtocolVersion { major: 2, minor: 0 }));
    }

    #[test]
    fn unknown_major_is_rejected_not_misparsed() {
        let env = ProtocolEnvelope {
            protocol: ProtocolVersion { major: 2, minor: 0 },
            body: ClientCommand::Quit,
            capabilities: Vec::new(),
        };
        assert_eq!(
            env.into_body().unwrap_err(),
            ProtocolError::IncompatibleMajor { got: 2, ours: 1 }
        );
    }

    #[test]
    fn wrap_stamps_current_version_and_unwraps() {
        let env = ProtocolEnvelope::wrap(ClientCommand::Quit);
        assert_eq!(env.protocol, PROTOCOL_VERSION);
        assert!(matches!(env.into_body(), Ok(ClientCommand::Quit)));
    }

    #[test]
    fn envelope_wire_format_is_stable() {
        // Golden fixture: an envelope's JSON shape must not drift within a major.
        let env = ProtocolEnvelope::wrap(ClientCommand::Quit);
        let json = serde_json::to_string(&env).unwrap();
        assert_eq!(
            json,
            r#"{"protocol":{"major":1,"minor":30},"body":{"type":"quit"},"capabilities":["optional_workspace","tool_execution_timing","bot_workspace_decoupling","bot_capability_parity"]}"#
        );
        // And it round-trips.
        let back: ProtocolEnvelope<ClientCommand> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, env);
    }
}
