//! Convert persisted `leveler-model` message rows into the neutral transcript
//! items the memory extractor consumes.
//!
//! The memory crate owns the condensation algorithm and its byte budget; this
//! module owns the storage-schema mapping. Rows the conversation never showed
//! the model as a person's words — protocol repairs, runtime notices, fold
//! breadcrumbs — are excluded so they can never be mistaken for user intent.
//! An unparseable payload fails the job instead of silently shrinking the
//! evidence.

use std::collections::{HashMap, HashSet};

use leveler_mindspace::memory_engine::capture_transcript::{TranscriptItem, TranscriptToolCall};
use leveler_model::{ContentPart, ImageSource, Message, Role, TranscriptOrigin};

/// Convert one turn range's stored payloads, in durable order.
///
/// The returned items drop the standing system prompt (it is not conversation)
/// and any harness-authored user-transport row. Assistant reasoning is dropped
/// as well: it is the model's private deliberation, not evidence, and an
/// observation that promoted a reasoning-only guess ("the date is simulated")
/// into a project fact is how a session contaminates later ones. The assistant's
/// delivered text and tool results remain the evidence capture may use.
pub(crate) fn transcript_items(payloads: &[String]) -> Result<Vec<TranscriptItem>, String> {
    transcript_items_and_handled_memory_facts(payloads).map(|(items, _)| items)
}

/// Read exactly one turn at a time. Call IDs can be reused in another turn,
/// and the condensed transcript deliberately omits those IDs.
pub(super) fn transcript_items_and_handled_memory_facts(
    payloads: &[String],
) -> Result<(Vec<TranscriptItem>, HashSet<String>), String> {
    let mut messages = Vec::with_capacity(payloads.len());
    for payload in payloads {
        let message: Message = serde_json::from_str(payload)
            .map_err(|error| format!("stored message payload is not a message: {error}"))?;
        messages.push(message);
    }

    let handled = handled_memory_facts(&messages);

    // Tool results carry only a call id in storage; recover the tool name from
    // the assistant call that produced them.
    let mut tool_names = HashMap::new();
    for message in &messages {
        for part in &message.content {
            if let ContentPart::ToolCall { call } = part {
                tool_names.insert(call.id.as_str().to_owned(), call.name.clone());
            }
        }
    }

    let mut items = Vec::new();
    for message in messages {
        if message.role == Role::System {
            continue;
        }
        if matches!(
            message.origin,
            Some(
                TranscriptOrigin::ProtocolRepair { .. }
                    | TranscriptOrigin::RuntimeNotice { .. }
                    | TranscriptOrigin::BackgroundTaskResults { .. }
                    | TranscriptOrigin::CompactionSummary { .. }
            )
        ) {
            continue;
        }
        match message.role {
            Role::User => {
                let text = message.text_content();
                let text = text.trim();
                if !text.is_empty() {
                    items.push(TranscriptItem::User {
                        text: text.to_owned(),
                    });
                }
            }
            Role::Assistant => {
                let mut text = String::new();
                let mut tool_calls = Vec::new();
                for part in message.content {
                    match part {
                        ContentPart::Text { text: part } => text.push_str(&part),
                        ContentPart::ToolCall { call } => tool_calls.push(TranscriptToolCall {
                            name: call.name,
                            arguments: call.arguments.to_string(),
                        }),
                        ContentPart::Reasoning { .. } => {}
                        ContentPart::SignedReasoning { .. } => {}
                        ContentPart::RedactedReasoning { .. } => {}
                        ContentPart::Image { source } => {
                            items.push(image_item(source));
                        }
                        ContentPart::ToolResult { .. } => {}
                    }
                }
                let text = text.trim();
                if !text.is_empty() || !tool_calls.is_empty() {
                    items.push(TranscriptItem::Assistant {
                        text: text.to_owned(),
                        tool_calls,
                    });
                }
            }
            Role::Tool => {
                for part in message.content {
                    let ContentPart::ToolResult { result } = part else {
                        continue;
                    };
                    items.push(TranscriptItem::ToolResult {
                        tool: tool_names
                            .get(result.call_id.as_str())
                            .cloned()
                            .unwrap_or_else(|| "unknown".to_owned()),
                        content: result.content,
                        is_error: result.is_error,
                    });
                }
            }
            Role::System => {}
        }
    }
    Ok((items, handled))
}

/// Only a unique assistant call followed by its successful tool result is
/// evidence of a handled fact. Ignore synthetic messages and result prose.
fn handled_memory_facts(messages: &[Message]) -> HashSet<String> {
    enum Write<'a> {
        Pending(&'a str),
        Saved(&'a str),
        Invalid,
    }

    let mut writes = HashMap::new();
    for message in messages.iter().filter(|m| m.origin.is_none()) {
        for part in &message.content {
            match (&message.role, part) {
                (Role::Assistant, ContentPart::ToolCall { call }) => {
                    let id = call.id.as_str();
                    if id.trim().is_empty() {
                        continue;
                    }
                    let fact = match call.name.as_str() {
                        "memory_remember" => call.arguments.get("content"),
                        "memory_correct" => call.arguments.get("new_fact"),
                        _ => None,
                    }
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty());
                    // Reused IDs are ambiguous even after a successful result.
                    writes
                        .entry(id)
                        .and_modify(|v| *v = Write::Invalid)
                        .or_insert(fact.map_or(Write::Invalid, Write::Pending));
                }
                (Role::Tool, ContentPart::ToolResult { result }) => {
                    let state = writes
                        .entry(result.call_id.as_str())
                        .or_insert(Write::Invalid);
                    *state = match *state {
                        Write::Pending(text) if !result.is_error => Write::Saved(text),
                        _ => Write::Invalid,
                    };
                }
                _ => {}
            }
        }
    }
    writes
        .into_values()
        .filter_map(|state| match state {
            Write::Saved(text) => Some(text.to_owned()),
            _ => None,
        })
        .collect()
}

fn image_item(source: ImageSource) -> TranscriptItem {
    match source {
        ImageSource::Url { .. } => TranscriptItem::Image {
            media_type: "image/url".to_owned(),
            byte_len: 0,
        },
        ImageSource::Base64 { media_type, data } => TranscriptItem::Image {
            media_type,
            byte_len: data.len(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_core::ToolCallId;
    use leveler_model::{ToolCall, ToolResultContent};

    fn payload(message: &Message) -> String {
        serde_json::to_string(message).expect("message serializes")
    }

    fn memory_call(id: &str, name: &str, arguments: serde_json::Value) -> Message {
        Message::from_parts(
            Role::Assistant,
            vec![ContentPart::ToolCall {
                call: ToolCall {
                    id: ToolCallId::new(id),
                    name: name.to_owned(),
                    arguments,
                },
            }],
            None,
        )
    }

    fn memory_result(id: &str, is_error: bool) -> Message {
        Message::from_parts(
            Role::Tool,
            vec![ContentPart::ToolResult {
                result: ToolResultContent {
                    call_id: ToolCallId::new(id),
                    content: "not evidence".to_owned(),
                    is_error,
                },
            }],
            None,
        )
    }

    fn handled(messages: &[Message]) -> HashSet<String> {
        let rows: Vec<_> = messages.iter().map(payload).collect();
        transcript_items_and_handled_memory_facts(&rows).unwrap().1
    }

    #[test]
    fn handled_facts_use_only_successful_write_arguments_by_id() {
        let messages = [
            memory_call(
                "a",
                "memory_remember",
                serde_json::json!({
                    "scope": "global", "content": "  Rust  1.90!  "
                }),
            ),
            memory_call(
                "b",
                "memory_correct",
                serde_json::json!({
                    "path": "p", "fact": "old", "new_fact": "\nGo.\t"
                }),
            ),
            memory_call(
                "c",
                "memory_remember",
                serde_json::json!({"content": "failed"}),
            ),
            memory_call(
                "d",
                "memory_forget",
                serde_json::json!({"fact": "forgotten"}),
            ),
            memory_result("d", false),
            memory_result("b", false),
            memory_result("c", true),
            memory_result("a", false),
        ];
        assert_eq!(
            handled(&messages),
            HashSet::from(["Rust  1.90!".to_owned(), "Go.".to_owned()])
        );
        assert!(handled(&messages[..4]).is_empty());
        assert!(handled(&messages[4..]).is_empty());
    }

    #[test]
    fn ambiguous_or_synthetic_pairs_do_not_suppress_learning() {
        let call = memory_call(
            "a",
            "memory_remember",
            serde_json::json!({"content": "fact"}),
        );
        let result = memory_result("a", false);
        let mut notice = result.clone();
        notice.origin = Some(TranscriptOrigin::RuntimeNotice {
            notice: leveler_model::RuntimeNoticeKind::CrashRecovery,
        });
        let mut user = call.clone();
        user.role = Role::User;
        assert!(handled(&[user, result.clone()]).is_empty());
        assert!(handled(&[call.clone(), notice]).is_empty());
        assert!(handled(&[result.clone(), call.clone()]).is_empty());
        assert!(handled(&[call.clone(), result.clone(), call.clone()]).is_empty());
        assert!(handled(&[call, result.clone(), result]).is_empty());
    }

    #[test]
    fn tool_results_recover_the_calling_tool_name() {
        let call = ToolCall {
            id: ToolCallId::new("call_1"),
            name: "read".to_owned(),
            arguments: serde_json::json!({"path": "src/lib.rs"}),
        };
        let assistant = Message::from_parts(
            Role::Assistant,
            vec![
                ContentPart::Text {
                    text: "checking".to_owned(),
                },
                ContentPart::ToolCall { call },
            ],
            None,
        );
        let tool = Message::from_parts(
            Role::Tool,
            vec![ContentPart::ToolResult {
                result: ToolResultContent {
                    call_id: ToolCallId::new("call_1"),
                    content: "fn main() {}".to_owned(),
                    is_error: false,
                },
            }],
            None,
        );
        let items = transcript_items(&[payload(&assistant), payload(&tool)]).expect("items");
        assert_eq!(
            items,
            vec![
                TranscriptItem::Assistant {
                    text: "checking".to_owned(),
                    tool_calls: vec![TranscriptToolCall {
                        name: "read".to_owned(),
                        arguments: "{\"path\":\"src/lib.rs\"}".to_owned(),
                    }],
                },
                TranscriptItem::ToolResult {
                    tool: "read".to_owned(),
                    content: "fn main() {}".to_owned(),
                    is_error: false,
                },
            ]
        );
    }

    #[test]
    fn assistant_reasoning_never_reaches_memory_capture() {
        let assistant = Message::from_parts(
            Role::Assistant,
            vec![
                ContentPart::Reasoning {
                    text: "the current date is simulated".to_owned(),
                },
                ContentPart::Text {
                    text: "answer".to_owned(),
                },
            ],
            None,
        );
        let items = transcript_items(&[payload(&assistant)]).expect("items");
        assert!(
            !items
                .iter()
                .any(|item| matches!(item, TranscriptItem::Reasoning { .. })),
            "assistant reasoning is not evidence and must not reach capture: {items:?}"
        );
        assert!(
            items.iter().any(
                |item| matches!(item, TranscriptItem::Assistant { text, .. } if text == "answer")
            ),
            "the assistant's delivered text still reaches capture: {items:?}"
        );
    }

    #[test]
    fn harness_notices_are_not_user_intent() {
        let repair = Message::from_parts(
            Role::User,
            vec![ContentPart::Text {
                text: "protocol repair".to_owned(),
            }],
            Some(TranscriptOrigin::RuntimeNotice {
                notice: leveler_model::RuntimeNoticeKind::CrashRecovery,
            }),
        );
        assert!(
            transcript_items(&[payload(&repair)])
                .expect("items")
                .is_empty()
        );
    }

    #[test]
    fn a_corrupt_payload_fails_instead_of_shrinking_the_evidence() {
        let error = transcript_items(&["not json".to_owned()]).unwrap_err();
        assert!(error.contains("stored message payload"));
    }
}
