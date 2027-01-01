//! Streaming decode: turns OpenAI chat SSE chunks into unified [`ModelEvent`]s,
//! reassembling tool-call arguments that arrive fragmented across many chunks
//! (spec §10.4, §53.11-12).

use std::collections::{BTreeMap, BTreeSet};

use leveler_core::ToolCallId;
use leveler_model::{FinishReason, ModelError, ModelErrorKind, ModelEvent, TokenUsage, ToolCall};

use super::wire::ChatChunk;

/// Maximum tool-argument bytes retained and emitted for one model response.
const MAX_TOOL_ARGUMENT_BYTES: usize = 8 * 1024 * 1024;
/// Maximum distinct streaming tool-call slots retained for one response.
const MAX_TOOL_CALLS: usize = 128;
/// Tool names and provider call IDs should be small protocol metadata.
const MAX_TOOL_METADATA_BYTES: usize = 8 * 1024;

/// Map an OpenAI finish-reason string to the unified enum.
pub(super) fn map_finish_reason(reason: &str) -> FinishReason {
    match reason {
        "stop" => FinishReason::Stop,
        "length" => FinishReason::Length,
        "tool_calls" | "function_call" => FinishReason::ToolCalls,
        "content_filter" => FinishReason::ContentFilter,
        "insufficient_system_resource" => FinishReason::InsufficientSystemResource,
        "aborted" => FinishReason::Aborted,
        _ => FinishReason::Other,
    }
}

/// Per-tool-call assembly state, keyed by streaming `index`.
#[derive(Debug, Default)]
struct ToolCallState {
    id: Option<String>,
    name: Option<String>,
    arguments: String,
    started_emitted: bool,
}

/// Stateful assembler consuming decoded chunks and emitting unified events.
#[derive(Debug)]
pub struct ChatStreamAssembler {
    tool_calls: BTreeMap<usize, ToolCallState>,
    tool_argument_bytes: usize,
    max_tool_argument_bytes: usize,
    max_tool_calls: usize,
    tool_arguments_overflowed: bool,
    has_output: bool,
    completed: bool,
    /// Provider content-safety refusal explanation, accumulated from deltas.
    refusal: Option<String>,
}

impl Default for ChatStreamAssembler {
    fn default() -> Self {
        Self {
            tool_calls: BTreeMap::new(),
            tool_argument_bytes: 0,
            max_tool_argument_bytes: MAX_TOOL_ARGUMENT_BYTES,
            max_tool_calls: MAX_TOOL_CALLS,
            tool_arguments_overflowed: false,
            has_output: false,
            completed: false,
            refusal: None,
        }
    }
}

impl ChatStreamAssembler {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    fn with_tool_argument_limit(limit: usize) -> Self {
        Self {
            max_tool_argument_bytes: limit,
            ..Self::default()
        }
    }

    /// Process one decoded chunk, returning the events it produced (in order).
    pub fn on_chunk(&mut self, chunk: ChatChunk) -> Vec<ModelEvent> {
        let mut events = Vec::new();
        let mut finish_reason: Option<String> = None;

        for choice in chunk.choices {
            let delta = choice.delta;

            if let Some(text) = delta.content.filter(|t| !t.is_empty()) {
                self.has_output = true;
                events.push(ModelEvent::TextDelta { delta: text });
            }
            if let Some(reasoning) = delta.reasoning_content.filter(|t| !t.is_empty()) {
                self.has_output = true;
                events.push(ModelEvent::ReasoningDelta { delta: reasoning });
            }
            if let Some(refusal) = delta.refusal.filter(|t| !t.trim().is_empty()) {
                // A refusal is a terminal provider answer even when it carries
                // no visible content; mark output so `[DONE]` finalizes it.
                self.has_output = true;
                let mut text = self.refusal.take().unwrap_or_default();
                if text.chars().count() < 1000 {
                    text.push_str(refusal.trim());
                }
                self.refusal = Some(text.chars().take(1000).collect());
            }

            for tc in delta.tool_calls {
                self.has_output = true;
                let index = tc.index;
                if self.tool_arguments_overflowed {
                    continue;
                }
                if !self.tool_calls.contains_key(&index)
                    && self.tool_calls.len() == self.max_tool_calls
                {
                    self.tool_arguments_overflowed = true;
                    events.push(stream_limit_error(format!(
                        "streamed tool calls exceeded the {}-call limit",
                        self.max_tool_calls
                    )));
                    continue;
                }
                let state = self.tool_calls.entry(index).or_default();
                if let Some(id) = tc.id.filter(|s| !s.is_empty()) {
                    if id.len() > MAX_TOOL_METADATA_BYTES {
                        self.tool_arguments_overflowed = true;
                        events.push(stream_limit_error(format!(
                            "streamed tool-call id exceeded the {MAX_TOOL_METADATA_BYTES}-byte limit"
                        )));
                        continue;
                    }
                    state.id = Some(id);
                }
                if let Some(func) = tc.function {
                    if let Some(name) = func.name.filter(|s| !s.is_empty()) {
                        if name.len() > MAX_TOOL_METADATA_BYTES {
                            self.tool_arguments_overflowed = true;
                            events.push(stream_limit_error(format!(
                                "streamed tool name exceeded the {MAX_TOOL_METADATA_BYTES}-byte limit"
                            )));
                            continue;
                        }
                        state.name = Some(name);
                    }
                    if let Some(args) = func.arguments.filter(|s| !s.is_empty()) {
                        let next_size = self.tool_argument_bytes.checked_add(args.len());
                        if next_size.is_none_or(|size| size > self.max_tool_argument_bytes) {
                            self.tool_arguments_overflowed = true;
                            events.push(stream_limit_error(format!(
                                "streamed tool arguments exceeded the {}-byte limit",
                                self.max_tool_argument_bytes
                            )));
                            continue;
                        }
                        if !state.started_emitted {
                            events.push(ModelEvent::ToolCallStarted {
                                index,
                                id: state.id.clone().map(ToolCallId::new),
                                name: state.name.clone(),
                            });
                            state.started_emitted = true;
                        }
                        events.push(ModelEvent::ToolCallArgumentsDelta {
                            index,
                            delta: args.clone(),
                        });
                        state.arguments.push_str(&args);
                        self.tool_argument_bytes = next_size.expect("size checked above");
                        continue;
                    }
                }
                // A tool-call slot opened with only id/name and no arg fragment yet.
                if !state.started_emitted && (state.id.is_some() || state.name.is_some()) {
                    events.push(ModelEvent::ToolCallStarted {
                        index,
                        id: state.id.clone().map(ToolCallId::new),
                        name: state.name.clone(),
                    });
                    state.started_emitted = true;
                }
            }

            // Defer finalization: DeepSeek puts `usage` in this same chunk, and a
            // consumer that stops at `MessageCompleted` would never see it.
            if let Some(reason) = choice.finish_reason {
                finish_reason = Some(reason);
            }
        }

        if let Some(usage) = chunk.usage {
            events.push(ModelEvent::UsageUpdated {
                usage: TokenUsage {
                    input_tokens: usage.prompt_tokens,
                    output_tokens: usage.completion_tokens,
                    cached_input_tokens: usage.cached_input_tokens(),
                    cached_input_tokens_reported: usage.cached_input_tokens_reported(),
                    cache_creation_input_tokens: usage.cache_write_tokens(),
                    reasoning_tokens: usage.reasoning_tokens(),
                },
            });
        }

        if let Some(reason) = finish_reason {
            events.extend(self.finalize(&reason));
        }

        events
    }

    /// Finalize a stream ended by OpenAI's explicit `[DONE]` sentinel.
    ///
    /// A sentinel after substantive output is a successful protocol-level
    /// completion even when no chunk carried `finish_reason`. An empty stream
    /// stays incomplete so the caller can surface `StreamInterrupted`.
    pub fn on_done(&mut self) -> Vec<ModelEvent> {
        if !self.has_output || self.completed {
            return Vec::new();
        }
        let reason = if self.tool_calls.is_empty() {
            "stop"
        } else {
            "tool_calls"
        };
        self.finalize(reason)
    }

    /// Emit completed tool calls (parsing their joined arguments) followed by
    /// the terminal `MessageCompleted`. Malformed argument JSON becomes an
    /// `Error` event — never a guessed execution (spec §10.4).
    fn finalize(&mut self, reason: &str) -> Vec<ModelEvent> {
        if self.completed {
            return Vec::new();
        }
        self.completed = true;
        let mut events = Vec::new();
        let mut seen_call_ids: BTreeSet<String> = BTreeSet::new();

        // Once the response crossed the global argument budget, do not turn any
        // partially retained data into executable calls. The decode error was
        // emitted at the offending delta.
        if self.tool_arguments_overflowed {
            self.tool_calls.clear();
            events.push(ModelEvent::MessageCompleted {
                finish_reason: map_finish_reason(reason),
            });
            return events;
        }

        // Provider-side interruption without a completed answer. Anything
        // partially streamed (uncommitted tool calls, preamble text) is kept
        // as stream progress by the round, never dispatched; the round's
        // bounded retry policy decides whether a replay is safe (no answer
        // text reached the caller). A partial tool batch is discarded, not
        // executed.
        if matches!(reason, "insufficient_system_resource" | "aborted") {
            self.tool_calls.clear();
            events.push(ModelEvent::Error {
                error: ModelError::new(
                    ModelErrorKind::StreamInterrupted,
                    format!("provider interrupted the response before completion ({reason})"),
                ),
            });
            return events;
        }
        // An explicit content-safety refusal with an empty/partial answer is a
        // terminal failure carrying the provider's explanation; never fold it
        // into an ordinary empty answer or dispatch its partial tool batch.
        if let Some(refusal) = self.refusal.take() {
            self.tool_calls.clear();
            events.push(ModelEvent::Error {
                error: ModelError::new(
                    ModelErrorKind::ContentFiltered,
                    format!("provider refused the response: {refusal}"),
                ),
            });
            return events;
        }

        for (index, state) in std::mem::take(&mut self.tool_calls) {
            let Some(name) = state.name else {
                // No function name ever arrived — nothing callable to complete.
                continue;
            };
            // Empty arguments are represented as an empty JSON object.
            let raw = if state.arguments.trim().is_empty() {
                "{}"
            } else {
                &state.arguments
            };
            // Strict JSON only. Never repair-and-execute: a guessed shell /
            // patch / delete payload would violate the execution boundary.
            // Decode errors are fed back by the agent so the model can resend.
            match serde_json::from_str::<serde_json::Value>(raw) {
                Ok(arguments) => {
                    let id = state
                        .id
                        .map(ToolCallId::new)
                        .unwrap_or_else(|| ToolCallId::new(format!("call_{index}")));
                    // One id identifies one call/result pair. Two calls with
                    // the same id cannot be paired unambiguously downstream;
                    // execute the first and refuse the duplicate explicitly.
                    if !seen_call_ids.insert(id.as_str().to_string()) {
                        events.push(ModelEvent::Error {
                            error: ModelError::new(
                                ModelErrorKind::Decode,
                                format!(
                                    "tool call at index {index} reused id `{}`; the duplicate was \
                                     not executed because its result could not be paired",
                                    id.as_str()
                                ),
                            ),
                        });
                        continue;
                    }
                    events.push(ModelEvent::ToolCallCompleted {
                        call: ToolCall {
                            id,
                            name,
                            arguments,
                        },
                    });
                }
                Err(e) => {
                    // A `length` finish means the model hit its output-token cap
                    // mid-arguments, so the JSON is truncated (not malformed).
                    // Say so plainly instead of surfacing a raw parse error.
                    let error = if reason == "length" {
                        ModelError::new(
                            ModelErrorKind::Truncated,
                            format!(
                                "输出被 max_output_tokens 上限截断,工具调用 `{name}` 的参数不完整（提高该模型的 max_output_tokens,或让改动分批更小）"
                            ),
                        )
                    } else {
                        ModelError::new(
                            ModelErrorKind::Decode,
                            format!(
                                "tool call `{name}` (index {index}) had invalid JSON arguments: {e}"
                            ),
                        )
                    };
                    events.push(ModelEvent::Error { error });
                }
            }
        }

        events.push(ModelEvent::MessageCompleted {
            finish_reason: map_finish_reason(reason),
        });
        events
    }

    /// Whether a terminal `MessageCompleted` has already been emitted.
    pub fn is_completed(&self) -> bool {
        self.completed
    }
}

fn stream_limit_error(message: String) -> ModelEvent {
    ModelEvent::Error {
        error: ModelError::new(ModelErrorKind::Decode, message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(json: serde_json::Value) -> ChatChunk {
        serde_json::from_value(json).unwrap()
    }

    /// A provider that reuses one call id for two slots makes the result
    /// pairing ambiguous. The first slot keeps the id; the duplicate is
    /// refused with an explicit error rather than executed as a second call
    /// the transcript cannot pair.
    #[test]
    fn a_duplicate_tool_call_id_is_refused_not_executed_twice() {
        let mut assembler = ChatStreamAssembler::new();
        let mut events = assembler.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {"tool_calls": [
                {"index": 0, "id": "call_same", "function": {"name": "read", "arguments": "{\"path\":\"a\"}"}},
                {"index": 1, "id": "call_same", "function": {"name": "read", "arguments": "{\"path\":\"b\"}"}}
            ]}, "finish_reason": "tool_calls"}]
        })));
        events.extend(assembler.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {}, "finish_reason": "tool_calls"}]
        }))));
        let completed: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                ModelEvent::ToolCallCompleted { call } => Some(call),
                _ => None,
            })
            .collect();
        assert_eq!(
            completed.len(),
            1,
            "only one call may carry the id: {events:?}"
        );
        assert_eq!(completed[0].id.as_str(), "call_same");
        assert_eq!(completed[0].arguments["path"], "a");
        assert!(
            events.iter().any(|event| matches!(
                event,
                ModelEvent::Error { error } if error.message.contains("reused id")
            )),
            "the ambiguity must be an explicit error: {events:?}"
        );
    }

    #[test]
    fn text_deltas_are_emitted() {
        let mut a = ChatStreamAssembler::new();
        let evs = a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {"content": "Hel"}}]
        })));
        assert_eq!(
            evs,
            vec![ModelEvent::TextDelta {
                delta: "Hel".into()
            }]
        );
    }

    /// A streamed content-safety refusal is terminal and carries the
    /// provider's explanation; it is not folded into an empty completion and
    /// a partial tool batch is not dispatched. Both the explicit-finish and
    /// `[DONE]`-finalized paths surface the same typed error.
    #[test]
    fn a_streamed_refusal_is_a_terminal_content_filtered_error() {
        let mut with_finish = ChatStreamAssembler::new();
        let events = with_finish.on_chunk(chunk(serde_json::json!({
            "choices": [{
                "delta": {
                    "refusal": "I can't help with that request.",
                    "tool_calls": [{
                        "index": 0, "id": "call_1",
                        "function": {"name": "read", "arguments": "{\"path\":\"a\"}"}
                    }]
                },
                "finish_reason": "stop"
            }]
        })));
        assert!(
            events.iter().any(|event| matches!(
                event,
                ModelEvent::Error { error }
                    if error.kind == ModelErrorKind::ContentFiltered
                        && error.message.contains("I can't help with that request.")
            )),
            "the refusal must be a typed failure: {events:?}"
        );
        assert!(
            !events.iter().any(|event| matches!(
                event,
                ModelEvent::ToolCallCompleted { .. } | ModelEvent::MessageCompleted { .. }
            )),
            "a refusal must not dispatch tools or complete as an answer: {events:?}"
        );

        let mut done_finalized = ChatStreamAssembler::new();
        let _ = done_finalized.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {"refusal": "refused by policy"}}]
        })));
        let done_events = done_finalized.on_done();
        assert!(
            done_events.iter().any(|event| matches!(
                event,
                ModelEvent::Error { error }
                    if error.kind == ModelErrorKind::ContentFiltered
                        && error.message.contains("refused by policy")
            )),
            "a refusal finalized by [DONE] must still surface: {done_events:?}"
        );
    }

    #[test]
    fn tool_call_arguments_reassembled_across_chunks() {
        let mut a = ChatStreamAssembler::new();
        a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {"tool_calls": [
                {"index": 0, "id": "call_1", "function": {"name": "grep", "arguments": "{\"pat"}}
            ]}}]
        })));
        a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {"tool_calls": [
                {"index": 0, "function": {"arguments": "tern\":\"x\"}"}}
            ]}}]
        })));
        let evs = a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {}, "finish_reason": "tool_calls"}]
        })));
        let completed = evs
            .iter()
            .find_map(|e| match e {
                ModelEvent::ToolCallCompleted { call } => Some(call),
                _ => None,
            })
            .expect("tool call should complete");
        assert_eq!(completed.name, "grep");
        assert_eq!(completed.id.as_str(), "call_1");
        assert_eq!(completed.arguments["pattern"], "x");
    }

    #[test]
    fn invalid_tool_arguments_produce_error_not_guess() {
        let mut a = ChatStreamAssembler::new();
        a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {"tool_calls": [
                {"index": 0, "id": "c1", "function": {"name": "f", "arguments": "{not json"}}
            ]}}]
        })));
        let evs = a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {}, "finish_reason": "tool_calls"}]
        })));
        assert!(evs.iter().any(|e| matches!(e, ModelEvent::Error { .. })));
        assert!(
            !evs.iter()
                .any(|e| matches!(e, ModelEvent::ToolCallCompleted { .. }))
        );
    }

    #[test]
    fn oversized_tool_arguments_emit_one_error_and_never_complete_a_call() {
        let mut a = ChatStreamAssembler::with_tool_argument_limit(8);
        let first = a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {"tool_calls": [
                {"index": 0, "id": "c1", "function": {"name": "f", "arguments": "{\"a\":"}}
            ]}}]
        })));
        assert!(!first.iter().any(|e| matches!(e, ModelEvent::Error { .. })));

        let overflow = a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {"tool_calls": [
                {"index": 0, "function": {"arguments": "12345}"}}
            ]}}]
        })));
        assert_eq!(
            overflow
                .iter()
                .filter(|e| matches!(e, ModelEvent::Error { .. }))
                .count(),
            1
        );
        assert!(!overflow.iter().any(|e| matches!(
            e,
            ModelEvent::ToolCallArgumentsDelta { delta, .. } if delta == "12345}"
        )));

        // Additional fragments do not produce repeated errors or retained data.
        let ignored = a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {"tool_calls": [
                {"index": 0, "function": {"arguments": "more"}}
            ]}}]
        })));
        assert!(ignored.is_empty());

        let done = a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {}, "finish_reason": "tool_calls"}]
        })));
        assert!(
            !done
                .iter()
                .any(|e| matches!(e, ModelEvent::ToolCallCompleted { .. }))
        );
    }

    #[test]
    fn distinct_tool_call_slots_are_bounded() {
        let mut a = ChatStreamAssembler::new();
        a.max_tool_calls = 1;
        a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {"tool_calls": [
                {"index": 0, "id": "c0", "function": {"name": "f"}}
            ]}}]
        })));
        let overflow = a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {"tool_calls": [
                {"index": 1, "id": "c1", "function": {"name": "f"}}
            ]}}]
        })));
        assert_eq!(a.tool_calls.len(), 1);
        assert!(overflow.iter().any(|event| matches!(
            event,
            ModelEvent::Error { error } if error.kind == ModelErrorKind::Decode
        )));
    }

    #[test]
    fn missing_tool_id_gets_stable_fallback() {
        let mut a = ChatStreamAssembler::new();
        a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {"tool_calls": [
                {"index": 0, "function": {"name": "f", "arguments": "{}"}}
            ]}}]
        })));
        let evs = a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {}, "finish_reason": "tool_calls"}]
        })));
        let call = evs
            .iter()
            .find_map(|e| match e {
                ModelEvent::ToolCallCompleted { call } => Some(call),
                _ => None,
            })
            .unwrap();
        assert_eq!(call.id.as_str(), "call_0");
    }

    /// Reasoning arrives as many small `reasoning_content` deltas before the
    /// answer. They must be surfaced in order and never promoted into text:
    /// the kernel concatenates the deltas into the assistant message it later
    /// replays to the provider.
    #[test]
    fn fragmented_reasoning_deltas_are_surfaced_in_order_before_the_answer() {
        let mut a = ChatStreamAssembler::new();
        let mut events = Vec::new();
        for (reasoning, content) in [
            (Some("think "), None),
            (Some("again "), None),
            (Some(""), None),
            (None, Some("answer")),
        ] {
            events.extend(a.on_chunk(chunk(serde_json::json!({
                "choices": [{"delta": {
                    "reasoning_content": reasoning,
                    "content": content
                }}]
            }))));
        }
        events.extend(a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {}, "finish_reason": "stop"}]
        }))));

        let reasoning: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                ModelEvent::ReasoningDelta { delta } => Some(delta.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(reasoning, vec!["think ", "again "]);
        let text: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                ModelEvent::TextDelta { delta } => Some(delta.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, vec!["answer"]);
    }

    #[test]
    fn usage_is_surfaced() {
        let mut a = ChatStreamAssembler::new();
        let evs = a.on_chunk(chunk(serde_json::json!({
            "choices": [],
            "usage": {"prompt_tokens": 12, "completion_tokens": 3}
        })));
        assert_eq!(
            evs,
            vec![ModelEvent::UsageUpdated {
                usage: TokenUsage {
                    input_tokens: 12,
                    output_tokens: 3,
                    cached_input_tokens: 0,
                    cached_input_tokens_reported: false,
                    cache_creation_input_tokens: 0,
                    reasoning_tokens: None,
                }
            }]
        );
    }

    /// The final usage chunk is where a reasoning-capable gateway reports the
    /// breakdown. It must reach the event with the total completion count
    /// intact, so later accounting never has to re-derive what was spent.
    #[test]
    fn reasoning_tokens_in_the_final_usage_chunk_are_surfaced() {
        let mut a = ChatStreamAssembler::new();
        a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {"content": "x"}}]
        })));
        let evs = a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {}, "finish_reason": "stop"}],
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 1000,
                "completion_tokens_details": {"reasoning_tokens": 700}
            }
        })));
        let usage = evs
            .iter()
            .find_map(|e| match e {
                ModelEvent::UsageUpdated { usage } => Some(*usage),
                _ => None,
            })
            .expect("final usage chunk must yield a usage event");
        assert_eq!(usage.output_tokens, 1000);
        assert_eq!(usage.reasoning_tokens, Some(700));
        assert_eq!(usage.visible_output_tokens(), Some(300));
        // Exactly one usage event: the assembler must not also emit a second,
        // reasoning-less one from the finish path.
        assert_eq!(
            evs.iter()
                .filter(|e| matches!(e, ModelEvent::UsageUpdated { .. }))
                .count(),
            1
        );
    }

    /// Several usage chunks are not summed by the assembler: each chunk is its
    /// own report of that moment's totals, and the consumer replaces rather
    /// than accumulates. Whatever the chunk says about reasoning follows the
    /// same rule.
    #[test]
    fn repeated_usage_chunks_are_reported_verbatim_and_not_summed() {
        let mut a = ChatStreamAssembler::new();
        let first = a.on_chunk(chunk(serde_json::json!({
            "choices": [],
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 400,
                "completion_tokens_details": {"reasoning_tokens": 250}
            }
        })));
        let second = a.on_chunk(chunk(serde_json::json!({
            "choices": [],
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 1000,
                "completion_tokens_details": {"reasoning_tokens": 700}
            }
        })));
        let usage_of = |evs: &[ModelEvent]| -> TokenUsage {
            evs.iter()
                .find_map(|e| match e {
                    ModelEvent::UsageUpdated { usage } => Some(*usage),
                    _ => None,
                })
                .expect("usage event")
        };
        assert_eq!(usage_of(&first).reasoning_tokens, Some(250));
        assert_eq!(usage_of(&second).reasoning_tokens, Some(700));
        assert_eq!(usage_of(&second).output_tokens, 1000);
    }

    /// DeepSeek sends `usage` in the same chunk that carries `finish_reason`.
    /// The consumer stops reading at `MessageCompleted`, so usage must be emitted
    /// before it or the whole turn reports no tokens at all.
    /// Invalid escapes must not be "repaired" into a ToolCallCompleted — that
    /// would execute guessed shell/patch arguments. Emit Decode so the agent
    /// can feed the error back and let the model resend valid JSON.
    #[test]
    fn stray_shell_escape_in_tool_args_emits_decode_error() {
        let mut a = ChatStreamAssembler::new();
        a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {"tool_calls": [{
                "index": 0, "id": "call_1",
                "function": {
                    "name": "run_command",
                    "arguments": r#"{"command":"curl -w \%{http_code} https://docs.atomgit.com/openapi"}"#
                }
            }]}}]
        })));
        let evs = a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {}, "finish_reason": "tool_calls"}]
        })));

        assert!(
            evs.iter().any(|e| matches!(e, ModelEvent::Error { .. })),
            "must emit Error, got {evs:?}"
        );
        assert!(
            !evs.iter()
                .any(|e| matches!(e, ModelEvent::ToolCallCompleted { .. })),
            "must not complete a tool call from repaired JSON, got {evs:?}"
        );
    }

    /// Bare control characters inside a JSON string are invalid. Never guess
    /// escapes and execute — surface Decode for agent-level retry.
    #[test]
    fn apply_patch_body_with_bare_newlines_emits_decode_error() {
        let mut a = ChatStreamAssembler::new();
        // A raw newline inside the JSON string — invalid JSON, not a tool call.
        let args =
            "{\"patch\":\"*** Begin Patch\n*** Update File: src/lib.rs\n-a\n+b\n*** End Patch\"}";
        a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {"tool_calls": [{
                "index": 0, "id": "call_1",
                "function": {"name": "apply_patch", "arguments": args}
            }]}}]
        })));
        let evs = a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {}, "finish_reason": "tool_calls"}]
        })));

        assert!(
            evs.iter().any(|e| matches!(e, ModelEvent::Error { .. })),
            "must emit Error, got {evs:?}"
        );
        assert!(
            !evs.iter()
                .any(|e| matches!(e, ModelEvent::ToolCallCompleted { .. })),
            "must not complete a tool call from repaired JSON, got {evs:?}"
        );
    }

    /// Markdown-fenced / prose-wrapped args are also not valid JSON arguments.
    #[test]
    fn markdown_fenced_tool_args_emit_decode_error() {
        let mut a = ChatStreamAssembler::new();
        a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {"tool_calls": [{
                "index": 0, "id": "call_1",
                "function": {
                    "name": "grep",
                    "arguments": "```json\n{\"pattern\": \"foo\"}\n```"
                }
            }]}}]
        })));
        let evs = a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {}, "finish_reason": "tool_calls"}]
        })));
        assert!(evs.iter().any(|e| matches!(e, ModelEvent::Error { .. })));
        assert!(
            !evs.iter()
                .any(|e| matches!(e, ModelEvent::ToolCallCompleted { .. }))
        );
    }

    #[test]
    fn usage_precedes_message_completed_in_the_same_chunk() {
        let mut a = ChatStreamAssembler::new();
        let evs = a.on_chunk(chunk(serde_json::json!({
            "choices": [{"index": 0, "delta": {"content": ""}, "finish_reason": "stop"}],
            "usage": {
                "prompt_tokens": 85,
                "completion_tokens": 32,
                "prompt_cache_hit_tokens": 64
            }
        })));

        let usage_at = evs
            .iter()
            .position(|e| matches!(e, ModelEvent::UsageUpdated { .. }))
            .expect("usage event must be emitted");
        let completed_at = evs
            .iter()
            .position(|e| matches!(e, ModelEvent::MessageCompleted { .. }))
            .expect("completion event must be emitted");
        assert!(
            usage_at < completed_at,
            "usage must precede completion, got {evs:?}"
        );
    }

    #[test]
    fn deepseek_prompt_cache_hit_is_surfaced() {
        let mut a = ChatStreamAssembler::new();
        let evs = a.on_chunk(chunk(serde_json::json!({
            "choices": [],
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 3,
                "prompt_cache_hit_tokens": 90,
                "prompt_cache_miss_tokens": 10
            }
        })));
        let ModelEvent::UsageUpdated { usage } = &evs[0] else {
            panic!("expected usage event, got {evs:?}");
        };
        assert_eq!(usage.input_tokens, 100);
        assert_eq!(usage.cached_input_tokens, 90);
        // `prompt_cache_miss_tokens` is the complement, already inside
        // `prompt_tokens`: it is never added on top of the input count.
        assert_eq!(usage.output_tokens, 3);
        assert_eq!(usage.cache_hit_rate(), 0.9);
    }

    /// OpenAI reports the same thing under `prompt_tokens_details.cached_tokens`.
    #[test]
    fn openai_cached_tokens_detail_is_surfaced() {
        let mut a = ChatStreamAssembler::new();
        let evs = a.on_chunk(chunk(serde_json::json!({
            "choices": [],
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 3,
                "prompt_tokens_details": {"cached_tokens": 64}
            }
        })));
        let ModelEvent::UsageUpdated { usage } = &evs[0] else {
            panic!("expected usage event, got {evs:?}");
        };
        assert_eq!(usage.cached_input_tokens, 64);
    }

    #[test]
    fn finalize_is_idempotent() {
        let mut a = ChatStreamAssembler::new();
        let first = a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {"content": "hi"}, "finish_reason": "stop"}]
        })));
        assert!(
            first
                .iter()
                .any(|e| matches!(e, ModelEvent::MessageCompleted { .. }))
        );
        let second = a.on_chunk(chunk(serde_json::json!({
            "choices": [{"delta": {}, "finish_reason": "stop"}]
        })));
        assert!(
            !second
                .iter()
                .any(|e| matches!(e, ModelEvent::MessageCompleted { .. }))
        );
    }

    #[test]
    fn cached_and_cache_write_tokens_are_reported_as_distinct_subsets() {
        let mut a = ChatStreamAssembler::new();
        let evs = a.on_chunk(chunk(serde_json::json!({
            "choices": [],
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 3,
                "prompt_tokens_details": {"cached_tokens": 64, "cache_write_tokens": 20}
            }
        })));
        let ModelEvent::UsageUpdated { usage } = &evs[0] else {
            panic!("expected usage event, got {evs:?}");
        };
        assert_eq!(usage.input_tokens, 100);
        assert_eq!(usage.cached_input_tokens, 64);
        assert_eq!(usage.cache_creation_input_tokens, 20);
        assert_eq!(usage.output_tokens, 3);
        assert_eq!(usage.total(), 103);
    }

    #[test]
    fn provider_interruption_finish_reasons_emit_a_stream_error_and_never_complete_the_round() {
        for reason in ["insufficient_system_resource", "aborted"] {
            let mut assembler = ChatStreamAssembler::new();
            let mut events = assembler.on_chunk(chunk(serde_json::json!({
                "choices": [{
                    "delta": {
                        "content": "partial answer",
                        "tool_calls": [{
                            "index": 0,
                            "id": "call_cut",
                            "function": {"name": "read", "arguments": "{\"path\":\"a\"}"}
                        }]
                    },
                    "finish_reason": reason
                }],
                "usage": {"prompt_tokens": 10, "completion_tokens": 4}
            })));
            events.extend(assembler.on_chunk(chunk(serde_json::json!({
                "choices": [{"delta": {}, "finish_reason": "stop"}]
            }))));
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, ModelEvent::MessageCompleted { .. })),
                "{reason}: an interrupted response is never a completed round: {events:?}"
            );
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, ModelEvent::ToolCallCompleted { .. })),
                "{reason}: a partial tool batch is discarded, never dispatched: {events:?}"
            );
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, ModelEvent::UsageUpdated { .. })),
                "{reason}: usage already reported stays settled: {events:?}"
            );
            let error = events
                .iter()
                .find_map(|e| match e {
                    ModelEvent::Error { error } => Some(error),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{reason}: interruption error missing: {events:?}"));
            assert_eq!(error.kind, ModelErrorKind::StreamInterrupted, "{reason}");
            assert!(
                error.message.contains(reason),
                "{reason}: the provider reason is named: {}",
                error.message
            );
        }
    }

    #[test]
    fn interruption_finish_reason_maps_to_a_typed_finish_reason_for_non_streaming() {
        assert_eq!(
            map_finish_reason("insufficient_system_resource"),
            FinishReason::InsufficientSystemResource
        );
        assert_eq!(map_finish_reason("aborted"), FinishReason::Aborted);
        assert_eq!(map_finish_reason("something_else"), FinishReason::Other);
    }
}
