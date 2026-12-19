//! Product collaboration axis. Tool exposure belongs to goal capabilities.
//!
//! Pure types only — no I/O, no engine back-edges. Wiring lands in later waves.

use std::str::FromStr;

use serde::{Deserialize, Serialize};

use leveler_lifecycle::UnknownVariant;

/// How the user wants to collaborate this session.
///
/// Default is **Chat**: an ordinary session is a full Coding Agent that may
/// investigate, plan, edit, test and deliver without a durable goal. Goal is a
/// user decision (`/goal <task>`, `--collaboration goal`, the mode picker, a
/// confirmed plan): it binds the completion gate and cross-window continuity,
/// and the model may not enter it on its own.
///
/// This is the one authoritative default for a new session. An omitted wire
/// field, a fresh [`Application`](https://docs.rs/leveler-app) and a CLI run
/// with no `--collaboration` all resolve here — no client and no prompt
/// inspection decides the mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollaborationMode {
    /// Free-form chat; no update_goal requirement. The product default.
    #[default]
    Chat,
    /// Read-only planning; confirm → goal (W5).
    Plan,
    /// Drive until complete/blocked via update_goal. Entered only explicitly.
    Goal,
}

impl CollaborationMode {
    /// The axis an ORDINARY interactive session is created with.
    ///
    /// Every interactive host states this one value (the terminal, the Desktop
    /// bridge and the embedded runtime). It is the same product intent as
    /// [`CollaborationMode::default`]; the function stays as the named
    /// statement interactive hosts read, so a host cannot grow its own copy.
    pub const fn interactive_session() -> Self {
        Self::Chat
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Plan => "plan",
            Self::Goal => "goal",
        }
    }
}

impl FromStr for CollaborationMode {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "chat" => Self::Chat,
            "plan" => Self::Plan,
            "goal" => Self::Goal,
            other => {
                return Err(UnknownVariant {
                    kind: "collaboration mode",
                    value: other.to_string(),
                });
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_collaboration_is_chat() {
        assert_eq!(
            CollaborationMode::default(),
            CollaborationMode::Chat,
            "an unstated axis is a conversation; a goal needs an explicit user choice"
        );
        assert_eq!(
            CollaborationMode::interactive_session(),
            CollaborationMode::default(),
            "the interactive statement and the product default are one intent"
        );
    }
}
