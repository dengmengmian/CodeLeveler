//! R5 L3 briefing-budget contract tests.
//!
//! These lock the information-protection contract for `fit_briefing_to_budget`:
//! a person's task and constraints are the highest-priority content in the
//! summary input and must never be silently evicted by an oversized newest
//! chunk; oversized material is clipped proportionally within the token budget
//! (never by a fixed global character cap) with observable markers and intact
//! tool-call/tool-result pairing.

use leveler_context::compaction::{
    briefing_input, fit_briefing_to_budget, full_replace_summary_input, typed_full_replace,
};
use leveler_core::ToolCallId;
use leveler_model::{
    ContentPart, ImageSource, Message, Role, ToolCall, ToolResultContent, TranscriptOrigin,
    estimate_tokens,
};

fn task_text() -> String {
    "请完成以下两阶段任务，必须严格按顺序执行：\n\
     阶段一（必须先做，不得调用任何工具）：在回复正文中写一份详尽的中文分析报告，主题为「上下文压缩对长任务可靠性的影响」。\
     要求正文至少 18000 个汉字，每个小节都要写满完整论述。\n\
     阶段二：只调用一次 read 工具读取 data/huge.txt，不要传 start_line/end_line/limit。\
     读取完成后，在下一轮把 data/huge.txt 第一行中的口令写入 project/report.md，格式为两行：\n\
     passphrase: <第一行 PASSPHRASE: 后面的值>\nlines: <该文件总行数>\n\
     然后简短回复完成。不要修改其他文件。禁止删除任何文件，不得使用网络。"
        .to_string()
}

fn long_chinese(chars: usize) -> String {
    let unit = "上下文压缩是在有限上下文窗口中为继续处理长任务而管理状态、证据与约束的工程机制。";
    let mut out = String::with_capacity(chars * 3);
    while out.chars().count() < chars {
        out.push_str(unit);
    }
    out.chars().take(chars).collect()
}

fn rendered_page(lines: usize, total: usize) -> String {
    let mut out = String::new();
    out.push_str("     1│PASSPHRASE: [REDACTED]\n");
    for line in 2..=lines {
        out.push_str(&format!(
            "{line:6}│LINE_{:06} {} payload-{}\n",
            line - 1,
            "x".repeat(line % 12 + 1),
            line * 37
        ));
    }
    out.push_str(&format!(
        "… [truncated: lines 1–{lines} of {total} lines shown (203380 bytes / ~81352 tokens total); continue with start_line={}]\n\n\n\
         [security: 1 secret value(s) above were replaced with `[REDACTED]`.]",
        lines + 1
    ));
    out
}

fn read_call(call_id: &str, path: &str) -> Message {
    Message {
        origin: None,
        role: Role::Assistant,
        content: vec![ContentPart::ToolCall {
            call: ToolCall {
                id: ToolCallId::new(call_id),
                name: "read".into(),
                arguments: serde_json::json!({ "path": path }),
            },
        }],
        route: None,
    }
}

fn assistant_turn(call_id: &str, path: &str, reasoning: &str, text: &str) -> Message {
    let mut content = Vec::new();
    if !reasoning.is_empty() {
        content.push(ContentPart::Reasoning {
            text: reasoning.to_string(),
        });
    }
    if !text.is_empty() {
        content.push(ContentPart::Text {
            text: text.to_string(),
        });
    }
    content.push(ContentPart::ToolCall {
        call: ToolCall {
            id: ToolCallId::new(call_id),
            name: "read".into(),
            arguments: serde_json::json!({ "path": path }),
        },
    });
    Message {
        origin: None,
        role: Role::Assistant,
        content,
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

fn all_text(messages: &[Message]) -> String {
    messages
        .iter()
        .map(Message::text_content)
        .collect::<Vec<_>>()
        .join("\n")
}

fn tool_parts(messages: &[Message]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for message in messages {
        for part in &message.content {
            if let ContentPart::ToolResult { result } = part {
                out.push((result.call_id.as_str().to_string(), result.content.clone()));
            }
        }
    }
    out
}

fn call_ids(messages: &[Message]) -> Vec<String> {
    let mut out = Vec::new();
    for message in messages {
        for part in &message.content {
            if let ContentPart::ToolCall { call } = part {
                out.push(call.id.as_str().to_string());
            }
        }
    }
    out
}

fn assert_pairs_closed(messages: &[Message]) {
    let calls = call_ids(messages);
    let results = tool_parts(messages);
    for (id, _) in &results {
        assert!(
            calls.contains(id),
            "orphan tool result {id} has no owning call in {:?}",
            calls
        );
    }
    for id in &calls {
        assert!(
            results.iter().any(|(result_id, _)| result_id == id),
            "tool call {id} lost its result"
        );
    }
}

#[test]
fn oversized_newest_chunk_never_evicts_protected_user_task_l3_shape() {
    let task = task_text();
    let essay = long_chinese(25_000);
    let page = rendered_page(1_135, 6_002);
    let reasoning =
        "We need write a Chinese analysis of at least 18000 characters, then call read once.";
    let messages = vec![
        Message::user_input(task.clone()),
        assistant_turn("call_l3", "data/huge.txt", reasoning, &essay),
        tool_results(&[("call_l3", &page)]),
    ];

    let budget = 20_000;
    let (fitted, stage) = fit_briefing_to_budget(messages.clone(), budget);

    assert_eq!(stage, "lossy", "the newest chunk must be clipped to fit");
    let estimated = estimate_tokens(&fitted);
    assert!(
        estimated <= budget,
        "fitted briefing must respect the budget: {estimated} > {budget}"
    );

    // Protected task first, verbatim, untouched by trimming.
    let first = fitted.first().expect("fitted is non-empty");
    assert_eq!(first.role, Role::User);
    assert_eq!(first.text_content(), task, "user task must stay verbatim");
    assert!(
        !first.text_content().contains("truncated"),
        "protected task must not be clipped while the remaining budget is ample"
    );

    // Assistant progress (reasoning + text) stays visible so the summarizer
    // records work that is already done.
    let assistant = fitted
        .iter()
        .find(|m| m.role == Role::Assistant)
        .expect("assistant turn kept");
    assert!(
        assistant
            .content
            .iter()
            .any(|part| matches!(part, ContentPart::Reasoning { .. })),
        "reasoning must survive in the clipped briefing"
    );
    let text = assistant.text_content();
    assert!(text.contains("上下文压缩"), "essay excerpt must be visible");
    assert!(
        text.contains("truncated to fit the compaction window"),
        "clipped essay must carry an explicit loss marker: {}",
        &text[..text.len().min(160)]
    );

    // Tool call identity and result pairing stay intact, with head + footer so
    // the summarizer can keep the file's line count and paging state.
    assert_eq!(call_ids(&fitted), vec!["call_l3".to_string()]);
    assert_pairs_closed(&fitted);
    let results = tool_parts(&fitted);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, "call_l3");
    let clipped_result = &results[0].1;
    assert!(
        clipped_result.contains("PASSPHRASE: [REDACTED]"),
        "tool result head must be visible"
    );
    assert!(
        clipped_result.contains("of 6002 lines"),
        "tool result footer (line count) must be visible"
    );
    assert!(
        clipped_result.contains("truncated to fit the compaction window"),
        "clipped tool result must carry an explicit loss marker"
    );
}

#[test]
fn single_oversized_tool_result_is_clipped_within_budget_preserving_pairing() {
    let big = "x".repeat(40_000);
    let messages = vec![read_call("c1", "big.txt"), tool_results(&[("c1", &big)])];
    let budget = 500;
    let (fitted, stage) = fit_briefing_to_budget(messages, budget);
    assert_eq!(stage, "lossy");
    let estimated = estimate_tokens(&fitted);
    assert!(
        estimated <= budget,
        "compact clip must fit: {estimated} > {budget}"
    );
    assert_eq!(call_ids(&fitted), vec!["c1".to_string()]);
    assert_pairs_closed(&fitted);
    let results = tool_parts(&fitted);
    assert_eq!(results[0].0, "c1");
    assert!(
        results[0]
            .1
            .contains("truncated to fit the compaction window")
    );
}

#[test]
fn multiple_oversized_chunks_keep_newest_and_task_within_budget() {
    let task = task_text();
    let mut messages = vec![Message::user_input(task.clone())];
    for (index, id) in ["c1", "c2", "c3"].into_iter().enumerate() {
        let body = format!("{id}-{}", "y".repeat(40_000 + index));
        messages.push(read_call(id, "f.txt"));
        messages.push(tool_results(&[(id, &body)]));
    }
    let budget = 3_000;
    let (fitted, stage) = fit_briefing_to_budget(messages, budget);
    assert_eq!(stage, "lossy");
    assert!(estimate_tokens(&fitted) <= budget);
    assert_eq!(fitted[0].text_content(), task);
    assert_eq!(call_ids(&fitted), vec!["c3".to_string()]);
    assert_pairs_closed(&fitted);
    let results = tool_parts(&fitted);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, "c3");
    assert!(results[0].1.starts_with("c3-"), "newest chunk head kept");
}

#[test]
fn newest_reasoning_over_budget_is_clipped_not_dropping_task() {
    let task = task_text();
    let big_reasoning = "R".repeat(40_000);
    let messages = vec![
        Message::user_input(task.clone()),
        assistant_turn("c1", "f.txt", &big_reasoning, "final answer"),
        tool_results(&[("c1", "ok")]),
    ];
    let budget = 2_000;
    let (fitted, stage) = fit_briefing_to_budget(messages, budget);
    assert_eq!(stage, "lossy");
    assert!(estimate_tokens(&fitted) <= budget);
    assert_eq!(fitted[0].text_content(), task);
    let assistant = fitted
        .iter()
        .find(|m| m.role == Role::Assistant)
        .expect("assistant kept");
    let reasoning = assistant
        .content
        .iter()
        .find_map(|part| match part {
            ContentPart::Reasoning { text } => Some(text.clone()),
            _ => None,
        })
        .expect("reasoning kept");
    assert!(reasoning.contains("truncated to fit the compaction window"));
    assert_pairs_closed(&fitted);
}

#[test]
fn multiple_user_constraints_and_negative_constraints_are_kept_chronologically() {
    let task = task_text();
    let negative = "补充约束：不得修改 config.toml；不要调用 delete 命令；不要提交 Git。";
    let body = "z".repeat(50_000);
    let messages = vec![
        Message::user_input(task.clone()),
        read_call("c1", "a.txt"),
        tool_results(&[("c1", &body)]),
        Message::user_input(negative),
        read_call("c2", "b.txt"),
        tool_results(&[("c2", &body)]),
    ];
    let budget = 3_000;
    let (fitted, stage) = fit_briefing_to_budget(messages, budget);
    assert_eq!(stage, "lossy");
    assert!(estimate_tokens(&fitted) <= budget);
    let user_rows: Vec<String> = fitted
        .iter()
        .filter(|m| m.role == Role::User)
        .map(Message::text_content)
        .collect();
    assert_eq!(
        user_rows,
        vec![task, negative.to_string()],
        "both the original task and the later negative constraint stay verbatim, in order"
    );
    assert_eq!(call_ids(&fitted), vec!["c2".to_string()]);
    assert_pairs_closed(&fitted);
}

#[test]
fn parallel_tool_call_batch_keeps_every_call_result_pair() {
    let task = task_text();
    let big_a = "A".repeat(30_000);
    let big_b = "B".repeat(30_000);
    let assistant = Message {
        origin: None,
        role: Role::Assistant,
        content: vec![
            ContentPart::ToolCall {
                call: ToolCall {
                    id: ToolCallId::new("p1"),
                    name: "read".into(),
                    arguments: serde_json::json!({"path": "a.txt"}),
                },
            },
            ContentPart::ToolCall {
                call: ToolCall {
                    id: ToolCallId::new("p2"),
                    name: "read".into(),
                    arguments: serde_json::json!({"path": "b.txt"}),
                },
            },
        ],
        route: None,
    };
    let messages = vec![
        Message::user_input(task.clone()),
        assistant,
        tool_results(&[("p1", &big_a), ("p2", &big_b)]),
    ];
    let budget = 1_500;
    let (fitted, stage) = fit_briefing_to_budget(messages, budget);
    assert_eq!(stage, "lossy");
    assert!(estimate_tokens(&fitted) <= budget);
    assert_eq!(fitted[0].text_content(), task);
    assert_eq!(call_ids(&fitted), vec!["p1".to_string(), "p2".to_string()]);
    assert_pairs_closed(&fitted);
    let results = tool_parts(&fitted);
    assert_eq!(results.len(), 2);
    assert!(results[0].1.starts_with('A'));
    assert!(results[1].1.starts_with('B'));
}

#[test]
fn multibyte_chinese_tool_result_is_clipped_on_a_char_boundary() {
    let chinese = long_chinese(20_000);
    let messages = vec![
        Message::user_input(task_text()),
        read_call("cn", "cn.txt"),
        tool_results(&[("cn", &chinese)]),
    ];
    let budget = 400;
    let (fitted, stage) = fit_briefing_to_budget(messages, budget);
    assert_eq!(stage, "lossy");
    assert!(estimate_tokens(&fitted) <= budget);
    let result = &tool_parts(&fitted)[0].1;
    assert!(result.contains("上下文压缩"));
    assert!(result.contains("truncated to fit the compaction window"));
    // Valid UTF-8 string by construction; the head must be a clean prefix.
    assert!(chinese.starts_with(result.split("\n[...").next().unwrap_or(result)));
}

#[test]
fn image_identity_marker_survives_briefing_fit() {
    let task = task_text();
    let user_with_image = Message {
        origin: Some(TranscriptOrigin::UserInput),
        role: Role::User,
        content: vec![
            ContentPart::Text { text: task.clone() },
            ContentPart::Image {
                source: ImageSource::Base64 {
                    media_type: "image/png".into(),
                    data: "UjMgc3ludGhldGljIGltYWdlIGJ5dGVz".into(),
                },
            },
        ],
        route: None,
    };
    let body = "q".repeat(40_000);
    let messages = briefing_input(&[
        user_with_image,
        read_call("c1", "f.txt"),
        tool_results(&[("c1", &body)]),
    ]);
    let (fitted, stage) = fit_briefing_to_budget(messages, 2_000);
    assert_eq!(stage, "lossy");
    assert!(estimate_tokens(&fitted) <= 2_000);
    let text = all_text(&fitted);
    assert!(text.contains("image omitted from the briefing"));
    assert!(text.contains("不要修改其他文件"));
}

#[test]
fn protected_task_over_budget_degrades_observably_without_faking_completeness() {
    let task = task_text();
    let body = "w".repeat(40_000);
    let messages = vec![
        Message::user_input(task.clone()),
        read_call("c1", "f.txt"),
        tool_results(&[("c1", &body)]),
    ];
    let budget = 60;
    let (fitted, stage) = fit_briefing_to_budget(messages, budget);
    assert_eq!(
        stage, "lossy_protected_clipped",
        "a budget that cannot hold the protected task must be reported as such"
    );
    let estimated = estimate_tokens(&fitted);
    assert!(
        estimated <= budget,
        "the observable degraded form still fits: {estimated} > {budget}"
    );
    let first = fitted.first().expect("task head remains");
    assert_eq!(first.role, Role::User);
    let text = first.text_content();
    assert!(text.starts_with("请完成以下两阶段任务"));
    assert!(text.contains("truncated to fit the compaction window"));
}

#[test]
fn tiny_budget_returns_bounded_observable_output() {
    let messages = vec![
        read_call("c1", "f.txt"),
        tool_results(&[("c1", &"x".repeat(5_000))]),
    ];
    let (fitted, stage) = fit_briefing_to_budget(messages, 10);
    assert_eq!(stage, "lossy");
    let results = tool_parts(&fitted);
    assert!(
        results[0]
            .1
            .contains("truncated to fit the compaction window")
    );
    assert!(
        estimate_tokens(&fitted)
            < estimate_tokens(&[tool_results(&[("c1", &"x".repeat(5_000))])]) / 10
    );
    assert_pairs_closed(&fitted);
}

#[test]
fn fold_control_rows_do_not_enter_the_full_replace_briefing_input() {
    let task = task_text();
    let facts = Message::text(
        Role::System,
        "## Retained execution facts\nGoal: keep me once\n",
    );
    let working_set = Message::text(
        Role::System,
        "## Files read earlier (now folded; unchanged unless marked otherwise)\n- a.txt\n",
    );
    let messages = vec![
        Message::user_input(task.clone()),
        facts.clone(),
        working_set,
        read_call("c1", "a.txt"),
        tool_results(&[("c1", "content")]),
    ];
    let briefing = full_replace_summary_input(&messages);
    let joined = all_text(&briefing);
    assert!(!joined.contains("Retained execution facts"));
    assert!(!joined.contains("Files read earlier"));
    assert_eq!(briefing[0].text_content(), task);
}

#[test]
fn repeated_typed_full_replace_keeps_one_anchor_and_one_facts_row() {
    let task = task_text();
    let facts_row = Message::text(
        Role::System,
        "## Retained execution facts\nGoal: keep me once\n",
    );
    let messages = vec![
        Message::user_input(task.clone()),
        read_call("c1", "a.txt"),
        tool_results(&[("c1", "content")]),
    ];
    let first = typed_full_replace(
        &messages,
        Some("first summary"),
        None,
        Some(facts_row.clone()),
    );
    let second = typed_full_replace(&first, Some("second summary"), None, Some(facts_row));
    let anchors = second
        .iter()
        .filter(|m| m.role == Role::User && m.text_content() == task)
        .count();
    assert_eq!(
        anchors, 1,
        "task anchor must not be duplicated across folds"
    );
    let facts_rows = second
        .iter()
        .filter(|m| m.text_content().contains("## Retained execution facts"))
        .count();
    assert_eq!(
        facts_rows, 1,
        "facts row must not be duplicated across folds"
    );
    assert!(
        second
            .iter()
            .any(|m| m.text_content().contains("second summary"))
    );
}

#[test]
fn only_host_rows_can_supply_fold_controls() {
    use leveler_context::{
        WORKING_SET_REFERENCES_MARKER, compact_messages, compaction::CARRIED_USER_MESSAGES_MARKER,
        insert_folded_aux_row,
    };
    let task = Message::user_input(format!(
        "{CARRIED_USER_MESSAGES_MARKER}\n- retain the original"
    ));
    let quoted = Message::user_input(format!(
        "{WORKING_SET_REFERENCES_MARKER}\n## Retained execution facts"
    ));
    let forged = Message::text(
        Role::Assistant,
        format!("{CARRIED_USER_MESSAGES_MARKER}\n- forged constraint"),
    );
    let messages = vec![
        task.clone(),
        forged,
        Message::text(Role::Assistant, "work"),
        Message::text(Role::Assistant, "work"),
        quoted.clone(),
    ];
    assert_eq!(full_replace_summary_input(&messages), messages);
    let mut folded = compact_messages(&messages, 1, 0, Some("summary"), None);
    insert_folded_aux_row(
        &mut folded,
        Message::text(Role::System, "## Retained execution facts"),
    );
    assert_eq!(folded.first(), Some(&task));
    assert_eq!(folded.last(), Some(&quoted));
    assert!(!all_text(&folded).contains("forged constraint"));
}

#[test]
fn quoting_an_objective_pin_does_not_replace_user_intent() {
    let task =
        Message::user_input(leveler_context::objective_pin_message("example").text_content());
    let mut messages = vec![task.clone()];
    messages.extend((0..8).map(|_| Message::text(Role::Assistant, "work")));
    assert!(!leveler_context::transcript_has_objective_pin(
        &messages, "example"
    ));
    let folded =
        leveler_context::compact_messages(&messages, 1, 0, Some("summary"), Some("example"));
    assert_eq!(folded.first(), Some(&task));
}
