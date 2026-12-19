use crate::EngineError;
use leveler_model::{Message, Role};

/// Versioned write-ahead record for the input that initiated a fresh user
/// turn. It lives in the same row that makes the turn `running`, so a crash
/// can leave the transcript projection behind but can never lose the accepted
/// request itself.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct TurnInitiationPayload<M = Message> {
    version: u8,
    initiating_message: M,
}

impl TurnInitiationPayload {
    const VERSION: u8 = 1;

    pub fn encode(message: &Message) -> Result<String, EngineError> {
        if message.role != Role::User {
            return Err(EngineError::Config(
                "a turn initiating message must have the user role".to_string(),
            ));
        }
        Ok(serde_json::to_string(&TurnInitiationPayload {
            version: Self::VERSION,
            initiating_message: message,
        })?)
    }

    pub fn decode(payload: &str) -> Result<Message, EngineError> {
        let decoded: Self = serde_json::from_str(payload)?;
        if decoded.version != Self::VERSION {
            return Err(EngineError::Corrupt(format!(
                "unsupported turn initiation payload version {}",
                decoded.version
            )));
        }
        if decoded.initiating_message.role != Role::User {
            return Err(EngineError::Corrupt(
                "turn initiation payload is not a user message".to_string(),
            ));
        }
        Ok(decoded.initiating_message)
    }
}
