//! R3 deterministic tests: headroom contract, Level-0 recoverable shrink,
//! briefing bounding, typed preservation and typed full replace.

use leveler_coding_context::FileStateTracker;
use leveler_context::compaction::briefing_input;
use leveler_core::ToolCallId;
use leveler_model::{
    ContentPart, ImageSource, Message, Role, RuntimeNoticeKind, ToolCall, ToolResultContent,
    TranscriptOrigin, estimate_tokens,
};

fn read_call(id: &str, path: &str) -> Message {
    Message {
        origin: None,
        role: Role::Assistant,
        content: vec![ContentPart::ToolCall {
            call: ToolCall {
                id: ToolCallId::new(id),
                name: "read".into(),
                arguments: serde_json::json!({"path": path}),
            },
        }],
        route: None,
    }
}

fn tool_results(results: &[(&str, &str)]) -> Message {
    Message {
        origin: None,
        role: Role::Tool,
        content: results
            .iter()
            .map(|(id, content)| ContentPart::ToolResult {
                result: ToolResultContent {
                    call_id: ToolCallId::new(*id),
                    content: (*content).to_string(),
                    is_error: false,
                },
            })
            .collect(),
        route: None,
    }
}

fn rendered_read(seed: &str, lines: usize) -> String {
    (1..=lines)
        .map(|line| format!("{line:6}│{seed} line {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn image_message(text: &str) -> Message {
    Message {
        origin: Some(TranscriptOrigin::UserInput),
        role: Role::User,
        content: vec![
            ContentPart::Text { text: text.into() },
            ContentPart::Image {
                source: ImageSource::Base64 {
                    media_type: "image/png".into(),
                    data: "UjMgc3ludGhldGljIGltYWdlIGJ5dGVz".into(),
                },
            },
        ],
        route: None,
    }
}

#[test]
fn level0_shrinks_externalized_preview_and_unchanged_read_preserving_pairing() {
    let dir = std::env::temp_dir().join(format!("leveler-r3-shrink-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("big.txt");
    let content = rendered_read("BODY", 120);
    std::fs::write(&file, &content).unwrap();
    let tracker = FileStateTracker::default();
    tracker.record_read(
        &file,
        FileStateTracker::fingerprint(content.as_bytes()),
        120,
        content.len() as u64,
        1,
        120,
    );
    let saved_preview = format!(
        "[tool output saved: /tmp/out.txt | sha256:abc | 50000 bytes. The preview below is partial; read the full output with read, passing this absolute path and start_line to page.]\n{}",
        "preview ".repeat(400)
    );
    let assistant = Message {
        origin: None,
        role: Role::Assistant,
        content: vec![
            ContentPart::ToolCall {
                call: ToolCall {
                    id: ToolCallId::new("c1"),
                    name: "read".into(),
                    arguments: serde_json::json!({"path": file.to_str().unwrap()}),
                },
            },
            ContentPart::ToolCall {
                call: ToolCall {
                    id: ToolCallId::new("c2"),
                    name: "command".into(),
                    arguments: serde_json::json!({"command": "echo"}),
                },
            },
        ],
        route: None,
    };
    let mut messages = vec![
        Message::user_input("task"),
        assistant,
        tool_results(&[("c1", &content), ("c2", &saved_preview)]),
    ];
    let (count, saved) =
        leveler_coding_context::shrink_recoverable_results(&mut messages, 1, 120, &tracker);
    assert_eq!(
        count, 2,
        "both the unchanged read and saved preview are recoverable"
    );
    assert!(saved > 0);
    let tool = &messages[2];
    let texts: Vec<&str> = tool
        .content
        .iter()
        .filter_map(|part| match part {
            ContentPart::ToolResult { result } => Some(result.content.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        texts[0].starts_with("[read result folded:"),
        "read reference: {}",
        texts[0]
    );
    assert!(texts[0].contains("unchanged since read"));
    assert!(texts[0].contains("identifier "));
    assert!(texts[0].contains("recover: read(path="));
    assert!(texts[1].contains("[The preview was reduced to its saved reference"));
    // Pairing: call ids are unchanged and the single assistant call message
    // still precedes its matching tool results.
    let ids: Vec<String> = tool
        .content
        .iter()
        .filter_map(|part| match part {
            ContentPart::ToolResult { result } => Some(result.call_id.as_str().to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(ids, vec!["c1".to_string(), "c2".to_string()]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn level0_refuses_stale_reads_and_unrecoverable_results() {
    let dir = std::env::temp_dir().join(format!("leveler-r3-stale-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("changed.txt");
    let original = rendered_read("OLD", 40);
    std::fs::write(&file, &original).unwrap();
    let tracker = FileStateTracker::default();
    tracker.record_read(
        &file,
        FileStateTracker::fingerprint(original.as_bytes()),
        40,
        original.len() as u64,
        1,
        40,
    );
    // The file changes on disk after the read: the recorded content is stale
    // and is the only copy still visible to the model.
    std::fs::write(&file, rendered_read("NEW", 40)).unwrap();
    let command = "command output only copy ".repeat(100);
    let mut messages = vec![
        Message::user_input("task"),
        read_call("c1", file.to_str().unwrap()),
        read_call("c2", "cmd"),
        tool_results(&[("c1", &original), ("c2", &command)]),
    ];
    let before = estimate_tokens(&messages);
    let (count, _) =
        leveler_coding_context::shrink_recoverable_results(&mut messages, 1, 1, &tracker);
    assert_eq!(count, 0, "stale and unrecoverable results stay verbatim");
    assert_eq!(estimate_tokens(&messages), before);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn briefing_input_keeps_reasoning_and_tool_results() {
    let long_result = "R".repeat(3_000);
    let input = vec![
        Message {
            origin: None,
            role: Role::Assistant,
            content: vec![
                ContentPart::Reasoning {
                    text: "private reasoning ".repeat(200),
                },
                ContentPart::Text {
                    text: "visible answer".into(),
                },
            ],
            route: None,
        },
        tool_results(&[("c1", &long_result)]),
    ];
    let briefed = briefing_input(&input);
    assert!(
        briefed[0].content.iter().any(|part| matches!(
            part,
            ContentPart::Reasoning { text } if text.contains("private reasoning")
        )),
        "reasoning is kept in the briefing input like R2"
    );
    assert!(briefed[0].text_content().contains("visible answer"));
    let ContentPart::ToolResult { result } = &briefed[1].content[0] else {
        panic!("tool result kept");
    };
    assert_eq!(
        result.content, long_result,
        "the briefing keeps the full tool result so the summary does not lose file details"
    );
    assert!(!result.content.contains("truncated for the briefing"));
    assert_eq!(
        input[1].content.len(),
        1,
        "the source transcript is untouched"
    );
}

#[test]
fn preserved_typed_rows_keep_background_results_pairing_closed() {
    let assistant = Message {
        origin: None,
        role: Role::Assistant,
        content: vec![ContentPart::ToolCall {
            call: ToolCall {
                id: ToolCallId::new("wait-1"),
                name: "wait_task".into(),
                arguments: serde_json::json!({"task_id": "bg-1"}),
            },
        }],
        route: None,
    };
    let bg = Message {
        origin: Some(TranscriptOrigin::BackgroundTaskResults {
            task_ids: vec!["bg-1".into()],
        }),
        role: Role::Tool,
        content: vec![ContentPart::ToolResult {
            result: ToolResultContent {
                call_id: ToolCallId::new("wait-1"),
                content: "background task bg-1 finished: exit 0".into(),
                is_error: false,
            },
        }],
        route: None,
    };
    let messages = vec![
        Message::user_input("task"),
        assistant.clone(),
        bg.clone(),
        Message::text(Role::Assistant, "later work"),
    ];
    let rows = leveler_context::preserved_typed_rows(&messages, &[]);
    assert!(rows.contains(&assistant), "owner assistant included");
    assert!(rows.contains(&bg), "typed background result included");
    // Orphan typed result without its owner downgrades to a System note
    // instead of emitting an orphan ToolResult.
    let orphan = vec![bg.clone()];
    let rows = leveler_context::preserved_typed_rows(&orphan, &[]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].role, Role::System);
    assert!(
        !rows[0]
            .content
            .iter()
            .any(|part| matches!(part, ContentPart::ToolResult { .. }))
    );
    assert!(
        rows[0]
            .text_content()
            .contains("background task bg-1 finished")
    );
}

#[test]
fn typed_full_replace_preserves_typed_state_and_never_orphans_results() {
    let goal = Message {
        origin: Some(TranscriptOrigin::RuntimeNotice {
            notice: RuntimeNoticeKind::ObjectiveSnapshot,
        }),
        role: Role::User,
        content: vec![ContentPart::Text {
            text: "GOAL CHECKPOINT: FACT goal=ship; requirement R1; plan step2".into(),
        }],
        route: None,
    };
    let bg_call = Message {
        origin: None,
        role: Role::Assistant,
        content: vec![ContentPart::ToolCall {
            call: ToolCall {
                id: ToolCallId::new("bg-call"),
                name: "wait_task".into(),
                arguments: serde_json::json!({"task_id": "bg-9"}),
            },
        }],
        route: None,
    };
    let bg_result = Message {
        origin: Some(TranscriptOrigin::BackgroundTaskResults {
            task_ids: vec!["bg-9".into()],
        }),
        role: Role::Tool,
        content: vec![ContentPart::ToolResult {
            result: ToolResultContent {
                call_id: ToolCallId::new("bg-call"),
                content: "bg-9 exit 0".into(),
                is_error: true,
            },
        }],
        route: None,
    };
    let previous_breadcrumb = Message {
        origin: Some(TranscriptOrigin::CompactionSummary {
            delivered_background_tasks: vec!["bg-8".into()],
        }),
        role: Role::User,
        content: vec![ContentPart::Text {
            text: "[Earlier context was compacted to fit the window: 2 steps elided.]".into(),
        }],
        route: None,
    };
    let incomplete = Message {
        origin: None,
        role: Role::Assistant,
        content: vec![ContentPart::ToolCall {
            call: ToolCall {
                id: ToolCallId::new("unfinished-call"),
                name: "read".into(),
                arguments: serde_json::json!({"path": "a.txt"}),
            },
        }],
        route: None,
    };
    let messages = vec![
        Message::text(Role::System, "## Project rule: keep it simple"),
        Message::user_input("TASK ANCHOR VERBATIM"),
        Message::user_input("STEER: do not touch docs/a.md"),
        image_message("look at the mockup"),
        goal,
        bg_call,
        bg_result,
        previous_breadcrumb,
        read_call("old-1", "old.txt"),
        tool_results(&[("old-1", "old content")]),
        incomplete,
    ];
    let facts = Message::text(
        Role::System,
        "## Retained execution facts (deterministic, not the model summary)\nTask objective: ship",
    );
    let out = leveler_context::typed_full_replace(
        &messages,
        Some("MODEL SUMMARY"),
        Some("ship"),
        Some(facts),
    );
    let text = out
        .iter()
        .map(|message| {
            let mut body = message.text_content();
            for part in &message.content {
                if let ContentPart::ToolResult { result } = part {
                    body.push('\n');
                    body.push_str(&result.content);
                }
            }
            body
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(out.iter().any(is_user_anchor), "verbatim task anchor");
    assert!(text.contains("## Project rule: keep it simple"));
    assert!(
        text.contains("STEER: do not touch docs/a.md"),
        "steer carried"
    );
    assert!(
        text.contains("picture 1 · ref ")
            && out
                .iter()
                .any(|m| m.text_content().starts_with("## User messages carried")),
        "carried row with image identity present: {text}"
    );
    assert!(text.contains("GOAL CHECKPOINT: FACT goal=ship"));
    assert!(text.contains("bg-9 exit 0"));
    assert!(text.contains("MODEL SUMMARY"));
    assert!(text.contains("unfinished-call"));
    assert!(text.contains("## Retained execution facts"));
    // Carrier summary keeps delivered background-task ids from the previous
    // breadcrumb and the typed background result.
    let breadcrumb = out
        .iter()
        .find(|m| matches!(m.origin, Some(TranscriptOrigin::CompactionSummary { .. })))
        .expect("new breadcrumb");
    if let Some(TranscriptOrigin::CompactionSummary {
        delivered_background_tasks,
    }) = &breadcrumb.origin
    {
        assert!(delivered_background_tasks.contains(&"bg-8".to_string()));
        assert!(delivered_background_tasks.contains(&"bg-9".to_string()));
    }
    // Never emit an orphan tool result.
    let mut calls = std::collections::HashSet::new();
    for message in &out {
        for part in &message.content {
            match part {
                ContentPart::ToolCall { call } => {
                    calls.insert(call.id.as_str().to_string());
                }
                ContentPart::ToolResult { result } => {
                    assert!(
                        calls.contains(result.call_id.as_str()),
                        "orphan result {}",
                        result.call_id.as_str()
                    );
                }
                _ => {}
            }
        }
    }
    // Incomplete call is not replayed as a ToolCall.
    assert!(
        !out.iter().any(|message| message.content.iter().any(|part| {
            matches!(part, ContentPart::ToolCall { call } if call.id.as_str() == "unfinished-call")
        }))
    );
}

fn is_user_anchor(message: &Message) -> bool {
    message.role == Role::User && message.text_content().contains("TASK ANCHOR VERBATIM")
}

#[test]
fn typed_full_replace_tail_only_when_headroom_allows() {
    let dir = std::env::temp_dir().join(format!("leveler-r3-tail-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("latest.txt");
    std::fs::write(&file, "latest").unwrap();
    let tracker = FileStateTracker::default();
    let messages = vec![
        Message::user_input("task anchor"),
        read_call("a1", "a.txt"),
        tool_results(&[("a1", &"old ".repeat(200))]),
        read_call("b1", file.to_str().unwrap()),
        tool_results(&[("b1", &"latest result ".repeat(40))]),
    ];
    let facts = Message::text(
        Role::System,
        "## Retained execution facts (deterministic, not the model summary)\nTask objective: task anchor",
    );
    let measure = |msgs: &[Message]| estimate_tokens(msgs);
    let (generous, tail) = leveler_coding_context::typed_full_replace_with_facts(
        &messages,
        Some("summary"),
        Some("task anchor"),
        facts.clone(),
        None,
        &tracker,
        100_000,
        1_000,
        None,
        &measure,
    );
    assert!(
        tail,
        "generous headroom keeps the newest complete exchange unit"
    );
    assert!(estimate_tokens(&generous) > 0);
    let (tight, tail) = leveler_coding_context::typed_full_replace_with_facts(
        &messages,
        Some("summary"),
        Some("task anchor"),
        facts,
        None,
        &tracker,
        10,
        10,
        None,
        &measure,
    );
    assert!(!tail, "tight headroom drops the working tail");
    assert!(
        !tight.iter().any(|m| m.content.iter().any(|p| {
            matches!(p, ContentPart::ToolResult { result } if result.call_id.as_str() == "b1")
        })),
        "dropped tail leaves no orphan result"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fit_briefing_to_budget_keeps_newest_turns_and_no_leading_orphan() {
    let big = "x".repeat(2_000);
    let mut messages = vec![Message::user_input("old ask")];
    for index in 0..8 {
        messages.push(read_call(&format!("c{index}"), "f.txt"));
        messages.push(tool_results(&[(&format!("c{index}"), &big)]));
    }
    let (fitted, stage) = leveler_context::fit_briefing_to_budget(messages.clone(), 200);
    assert!(matches!(stage, "verbatim_fitted" | "lossy"));
    assert!(!fitted.is_empty());
    assert_ne!(fitted.first().map(|m| m.role), Some(Role::Tool));
    assert!(
        estimate_tokens(&fitted) < estimate_tokens(&messages),
        "old turns were dropped"
    );
    // A single newest turn larger than the budget still yields a non-empty
    // bounded input via the lossy tool-result clip.
    let newest = messages[messages.len() - 2..].to_vec();
    let (lossy, stage) = leveler_context::fit_briefing_to_budget(newest, 10);
    assert_eq!(stage, "lossy");
    assert!(lossy.iter().any(|m| m.content.iter().any(|p| {
        match p {
            ContentPart::ToolResult { result } => result
                .content
                .contains("truncated to fit the compaction window"),
            _ => false,
        }
    })));
}

#[test]
fn headroom_requirement_is_capped_and_evaluated() {
    let mut messages = vec![Message::user_input("task")];
    for index in 0..2 {
        messages.push(read_call(&format!("h{index}"), "a.rs"));
        messages.push(tool_results(&[(&format!("h{index}"), &"y".repeat(2_000))]));
    }
    let req = leveler_context::working_headroom_requirement(
        &messages,
        6_000,
        24_576,
        Some(60_416),
        16_384,
    );
    assert!(req.typical_tool_batch_tokens > 0);
    assert!(req.required_working_headroom_tokens > 0);
    assert!(req.required_working_headroom_tokens <= req.dynamic_budget_tokens / 2);
    assert!(req.evaluate(12_000).satisfied);
    let unmet = req.evaluate(24_000);
    assert!(!unmet.satisfied);
    assert!(unmet.hard_capacity_ok);
}

#[test]
fn typed_full_replace_survives_snapshot_json_resume_round_trip() {
    let messages = vec![
        Message::user_input("task anchor"),
        read_call("r1", "a.txt"),
        tool_results(&[("r1", "old content")]),
        Message::user_input("STEER: keep constraints"),
    ];
    let facts = Message::text(
        Role::System,
        "## Retained execution facts (deterministic, not the model summary)\nTask objective: task anchor",
    );
    let out = leveler_context::typed_full_replace(
        &messages,
        Some("resume summary"),
        Some("task anchor"),
        Some(facts),
    );
    // The folded transcript is persisted as a JSON snapshot (Message[]) and
    // reloaded on resume; every typed row and the semantic summary survive.
    let json = serde_json::to_string(&out).unwrap();
    let reloaded: Vec<Message> = serde_json::from_str(&json).unwrap();
    assert_eq!(out, reloaded);
    let text = reloaded
        .iter()
        .map(Message::text_content)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("resume summary"));
    assert!(text.contains("STEER: keep constraints"));
    assert!(text.contains("## Retained execution facts"));
    assert!(text.contains("task anchor"));
}

#[test]
fn compact_at_span_keeps_the_exact_safe_boundary_and_split_turn_summary() {
    // Four complete exchange units after the anchor; keep the last unit.
    let mut messages = vec![Message::user_input("task anchor")];
    for index in 0..4 {
        messages.push(read_call(&format!("u{index}"), "f.txt"));
        messages.push(tool_results(&[(
            &format!("u{index}"),
            &format!("result {index}"),
        )]));
    }
    let units = leveler_context::complete_exchange_units(&messages);
    assert_eq!(units.len(), 4);
    let tail_start = units[3].0;
    let summary = "history\n\n---\n\n**Turn Context (split turn):**\n\nprefix work";
    let folded = leveler_coding_context::compact_messages_at_span(
        &messages,
        1,
        tail_start,
        Some(summary),
        Some("task anchor"),
    );
    let text = folded
        .iter()
        .map(Message::text_content)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("**Turn Context (split turn):**"));
    assert!(text.contains("prefix work"));
    // Only the newest unit's call/result remain verbatim; older units folded.
    assert_eq!(
        folded.iter().filter(|m| m.role == Role::Assistant).count(),
        1
    );
    assert!(
        folded.iter().any(|m| m.role == Role::Tool
            && matches!(&m.content[0], ContentPart::ToolResult { result } if result.call_id.as_str() == "u3")),
        "newest unit kept"
    );
    let mut calls = std::collections::HashSet::new();
    for message in &folded {
        for part in &message.content {
            match part {
                ContentPart::ToolCall { call } => {
                    calls.insert(call.id.as_str().to_string());
                }
                ContentPart::ToolResult { result } => {
                    assert!(calls.contains(result.call_id.as_str()));
                }
                _ => {}
            }
        }
    }
}
