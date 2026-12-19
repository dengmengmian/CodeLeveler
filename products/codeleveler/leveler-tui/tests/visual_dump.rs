//! TEMP: headless render of a realistic conversation, to eyeball display bugs.
use leveler_client_protocol::{MessageId, RuntimeEvent, SessionId, ToolCallId, UiSessionSnapshot};
use leveler_tui::action::Action;
use leveler_tui::reducer::reduce;
use leveler_tui::render::{item_render, render};
use leveler_tui::screen::Screen;
use leveler_tui::state::{AppState, Boot};
use leveler_tui::theme::Theme;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

fn screen_dump(state: &mut AppState, w: u16, h: u16) -> String {
    let backend = TestBackend::new(w, h);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| render(f, state)).unwrap();
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in 0..h {
        let mut x = 0u16;
        while x < w {
            let sym = buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" ");
            out.push_str(sym);
            let cw = unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
            x += cw;
        }
        out.push('\n');
    }
    out
}

fn line_text(l: &ratatui::text::Line) -> String {
    l.spans.iter().map(|s| s.content.as_ref()).collect()
}

fn opened() -> AppState {
    let mut s = AppState::new(
        Theme::no_color(),
        Boot {
            session_id: SessionId::new("s1"),
            user: "麻凡".into(),
            version: "0.1.0".into(),
            show_welcome: false,
            draft_path: None,
            history_path: None,
            context_window: 200_000,
            locale: leveler_tui::Locale::Zh,
            untrusted_config: Vec::new(),
            model_notice: None,
            thinking: None,
        },
    );
    let snap = UiSessionSnapshot {
        history: None,
        id: SessionId::new("s1"),
        execution_workspace: None,
        repository: Some("~/x".into()),
        task_status: None,
        task_terminal: None,
        goal: "g".into(),
        title: None,
        model: leveler_client_protocol::ModelRef::parse("deepseek/v3"),
        configured_model: None,
        model_switch: None,
        mode: leveler_client_protocol::PermissionProfile::Assisted,
        permission_contract: leveler_client_protocol::PermissionContract::V1,
        branch: Some("main".into()),
        status: "idle".into(),
        finalization_stage: None,
        messages: Vec::new(),
        pending_interactions: Vec::new(),
        available_models: Vec::new(),
        vision: false,
        last_sequence: None,
        latest_turn_ordinal: None,
        active_tools: Vec::new(),
        interrupted_tool_calls: Vec::new(),
        active_background_tasks: Vec::new(),
        background_tasks: Vec::new(),
        plan: None,
        diff: None,
        checkpoints: Vec::new(),
        recaps: Vec::new(),
        user_shells: Vec::new(),
        completion_report: None,
        thinking: None,
        work_profile: None,
        collaboration: None,
        execution_task: None,
        children: Vec::new(),
        foreign_origin: None,
        startup_recovery: None,
    };
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    s
}

/// Manual visual-inspection harness — renders a realistic conversation + the
/// full-screen views to text so display bugs (overflow, wrapping, alignment,
/// control chars) can be eyeballed headlessly. Not an assertion; run on demand:
///   cargo test -p leveler-tui --test visual_dump -- --ignored --nocapture
#[test]
#[ignore = "manual visual harness; run with --ignored --nocapture"]
fn visual_inspect() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserMessageAdded {
            message: leveler_client_protocol::UiMessage {
                id: MessageId::new("u1"),
                role: leveler_client_protocol::UiRole::User,
                text: "分析一下 usage resolver 的设计，给个对比表和代码示例".into(),
                ordinal: None,
                kind: None,
                images: 0,
                image_refs: Vec::new(),
            },
        }),
    );
    let md = "## Usage Resolver 设计\n\n\
        它把不同 provider 的 token 用量**归一化**到统一结构。核心在 `resolveUsage()`，见 `resolver.go:120`。\n\n\
        | Provider | 字段 | 归一化 |\n|---|---|---|\n\
        | OpenAI | `usage.total_tokens` | 直接取 |\n\
        | DeepSeek | `usage.prompt_cache_hit_tokens` | 需要合并 cache 命中 🔴 |\n\
        | 智谱 GLM | `usage.prompt_tokens` | 兼容层转换 |\n\n\
        示例(注意这行故意很长来测试代码块换行是否正确处理超出终端宽度的情况):\n\n\
        ```go\nfunc resolveUsage(raw map[string]any, provider string) (Usage, error) { return normalize(raw), nil } // 这是一个很长很长的注释确保超宽\n```\n\n\
        要点:\n- 每个 provider 一个 adapter\n- 失败回退到零值\n- 支持 cache 命中统计\n";
    let id = MessageId::new("a1");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: id.clone(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: id.clone(),
            delta: md.into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted {
            message_id: id.clone(),
        }),
    );

    // A couple of tool blocks + a sub-agent.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("t1"),
            name: "grep".into(),
            arguments: "{\"pattern\":\"resolveUsage\"}".into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id: ToolCallId::new("t1"),
            ok: true,
            preview: "resolver.go:120\tfunc resolveUsage(".into(),
            duration_ms: 12,
            applied_diff: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SubAgentUpdated {
            id: "ag1".into(),
            nickname: "Newton".into(),
            role: "explorer".into(),
            title: None,
            done: true,
            ok: true,
            detail: "resolver.go 定义了 4 个 provider adapter".into(),
            profile_id: None,
            profile_role: None,
            read_only: false,
            agent: None,
            contribution: None,
            outcome: None,
            stop: None,
            limit: None,
            background: None,
            scope: Vec::new(),
        }),
    );

    // Full-screen views.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::DiffUpdated {
            query_id: None,
            diff: leveler_client_protocol::UiDiff {
                files: (0..8)
                    .map(|i| leveler_client_protocol::UiDiffFile {
                        path: format!("internal/llm/adapter_{i}.go"),
                        added: i * 3,
                        removed: i,
                        patch: Some(format!(
                            "@@ -1 +1 @@\n-old line {i}\n+new line {i} 一些中文改动内容\n {}",
                            "x".repeat(90)
                        )),
                    })
                    .collect(),
            },
        }),
    );
    for (name, scr) in [("Diff", Screen::Diff), ("Tools", Screen::Tools)] {
        s.active_screen = scr;
        println!("\n╔══════ {name} screen 70x18 ══════╗");
        print!("{}", screen_dump(&mut s, 70, 18));
    }
    s.active_screen = Screen::Conversation;
    println!("\n╔══════ Conversation full screen 80x24 ══════╗");
    print!("{}", screen_dump(&mut s, 80, 24));

    for width in [96usize, 46] {
        println!("\n══════════ width {width} ══════════");
        for item in s.transcript.items() {
            for line in item_render(item, &s.theme, width, false, s.t()) {
                let t = line_text(&line);
                let w: usize = line
                    .spans
                    .iter()
                    .map(|sp| unicode_width::UnicodeWidthStr::width(sp.content.as_ref()))
                    .sum();
                let over = if w > width {
                    format!("  <<OVER {w}>>")
                } else {
                    String::new()
                };
                println!("|{t}{over}");
            }
            println!("|  ---");
        }
    }
}

/// Disclosure state matrix — every disclosure form the conversation can paint,
/// at realistic / narrow / wide sizes. Eyeball harness like `visual_inspect`:
///   cargo test -p leveler-tui --test visual_dump -- --ignored --nocapture
#[test]
#[ignore = "manual visual harness; run with --ignored --nocapture"]
fn visual_disclosure_matrix() {
    fn tool(s: &mut AppState, id: &str, name: &str, args: &str, ok: bool, preview: &str) {
        reduce(
            s,
            Action::Runtime(RuntimeEvent::ToolCallStarted {
                id: ToolCallId::new(id),
                name: name.into(),
                arguments: args.into(),
                parallel: false,
                model_step: None,
                answer_effect: None,
            }),
        );
        reduce(
            s,
            Action::Runtime(RuntimeEvent::ToolCallCompleted {
                exit_code: None,
                stop: None,
                id: ToolCallId::new(id),
                ok,
                preview: preview.into(),
                duration_ms: 1250,
                applied_diff: None,
            }),
        );
    }
    fn say(s: &mut AppState, id: &str, text: &str) {
        let mid = MessageId::new(id.to_string());
        reduce(
            s,
            Action::Runtime(RuntimeEvent::AssistantMessageStarted {
                message_id: mid.clone(),
            }),
        );
        reduce(
            s,
            Action::Runtime(RuntimeEvent::AssistantTextDelta {
                message_id: mid.clone(),
                delta: text.into(),
            }),
        );
        reduce(
            s,
            Action::Runtime(RuntimeEvent::AssistantMessageCompleted { message_id: mid }),
        );
    }

    let mut s = opened();
    s.transcript.push_user("梳理 resolver 并跑一遍测试".into());
    // V4: three historical disclosure kinds.
    tool(
        &mut s,
        "v1",
        "grep",
        r#"{"pattern":"resolveUsage"}"#,
        true,
        "resolver.go:120",
    );
    say(&mut s, "m1", "先看读取结果。");
    tool(
        &mut s,
        "v2",
        "read",
        r#"{"path":"resolver.go"}"#,
        true,
        "package resolver\nfunc x() {}",
    );
    say(&mut s, "m2", "跑一下测试。");
    tool(
        &mut s,
        "v3",
        "run_command",
        r#"{"program":"cargo","args":["test"]}"#,
        true,
        "exit: 0\nok. 12 passed",
    );
    // V6: failure collapsed (first error rides along).
    say(&mut s, "m3", "再跑一个失败的例子。");
    tool(
        &mut s,
        "v4",
        "run_command",
        r#"{"program":"cargo","args":["bogus"]}"#,
        false,
        "error: no such command: `bogus`\nhelp dump line 2",
    );
    // V8/V9: mixed batch + MCP-style unknown tool fallback.
    say(&mut s, "m4", "混合批次与未知工具。");
    tool(
        &mut s,
        "v5",
        "web_search",
        r#"{"query":"ratatui scroll"}"#,
        true,
        "3 results",
    );
    say(&mut s, "m5", "MCP 工具。");
    tool(
        &mut s,
        "v6",
        "mcp__demo__inspect",
        r#"{"target":"repo"}"#,
        true,
        "inspected",
    );
    // V10: edit + diff stays visible.
    say(&mut s, "m6", "然后做一处修改。");
    tool(
        &mut s,
        "v7",
        "apply_patch",
        "{\"patch\":\"*** Begin Patch\\n*** Update File: resolver.go\\n@@\\n-old\\n+new\\n*** End Patch\"}",
        true,
        "1 file changed",
    );
    say(&mut s, "m7", "完成。");

    for (w, h, label) in [
        (100u16, 30u16, "V4-V10 collapsed 100x30"),
        (60, 20, "V14 narrow 60x20"),
        (160, 50, "V15 wide 160x50"),
    ] {
        s.size = (w, h);
        println!("\n╔══════ {label} ══════╗");
        print!("{}", screen_dump(&mut s, w, h));
    }

    // V5: two historical groups expanded simultaneously (search + failure).
    let group_indices: Vec<usize> = s
        .transcript
        .items()
        .iter()
        .enumerate()
        .filter_map(|(i, it)| {
            matches!(it, leveler_tui::transcript::TranscriptItem::ToolGroup(_)).then_some(i)
        })
        .collect();
    s.transcript.toggle_tool_group_at(group_indices[0]);
    s.transcript.toggle_tool_group_at(group_indices[3]);
    s.size = (100, 40);
    println!("\n╔══════ V5+V7 two expanded (search + failed shell) 100x40 ══════╗");
    print!("{}", screen_dump(&mut s, 100, 40));

    // V11/V12: running tool with busy status + active plan.
    let mut live = opened();
    live.transcript.push_user("构建一次".into());
    reduce(
        &mut live,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("r1"),
            name: "run_command".into(),
            arguments: r#"{"program":"cargo","args":["build"]}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        }),
    );
    live.status = leveler_client_protocol::RuntimeStatus::Busy;
    println!("\n╔══════ V11/V12 running tool + busy 100x24 ══════╗");
    print!("{}", screen_dump(&mut live, 100, 24));
}

/// Dogfood: a background command's whole lifecycle through the real reducer.
/// The Conversation shows the task ENTITY once and the footer keeps the live
/// task, while the runtime's repeated wait/poll of that same task never claims
/// a Conversation row. Run on demand:
///   cargo test -p leveler-tui --test visual_dump -- --ignored --nocapture
#[test]
#[ignore = "manual visual harness; run with --ignored --nocapture"]
fn visual_background_timeline() {
    let mut s = opened();
    s.transcript
        .push_user("库已重建为空库。现在重跑 make up。".into());

    // The agent starts `make up` in the background.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("bg"),
            name: "run_command".into(),
            arguments: r#"{"program":"make","args":["up"],"background":true}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("bg"),
            ok: true,
            preview: "background task started\ntask_id: bg-1\nstatus: running".into(),
            duration_ms: 18,
            applied_diff: None,
            exit_code: Some(0),
            stop: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
            task_id: "bg-1".into(),
            program: "make".into(),
            args: vec!["up".into()],
            pid: None,
        }),
    );

    // The runtime waits and polls the SAME task three times; it keeps running.
    for (i, (name, preview)) in [
        (
            "wait_task",
            "task_id: bg-1\nstatus: running\n--- log ---\nbuilding...",
        ),
        (
            "wait_task",
            "task_id: bg-1\nstatus: running\n--- log ---\nbuilding...\nready",
        ),
        ("get_task", "task_id: bg-1\nstatus: running"),
    ]
    .iter()
    .enumerate()
    {
        let id = ToolCallId::new(format!("p{i}"));
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ToolCallStarted {
                id: id.clone(),
                name: (*name).into(),
                arguments: r#"{"task_id":"bg-1","timeout_seconds":120}"#.into(),
                parallel: false,
                model_step: None,
                answer_effect: None,
            }),
        );
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ToolCallCompleted {
                id,
                ok: true,
                preview: (*preview).into(),
                duration_ms: 120_000,
                applied_diff: None,
                exit_code: None,
                stop: None,
            }),
        );
    }

    println!("\n╔══════ background timeline (still running) 100x30 ══════╗");
    let dump = screen_dump(&mut s, 100, 30);
    print!("{dump}");
    assert!(
        dump.contains("后台运行"),
        "the background task entry is shown once: {dump}"
    );
    assert!(
        !dump.contains("等待后台任务"),
        "three wait/poll calls claim no Conversation row: {dump}"
    );
    assert!(dump.contains("make up"), "the task is named: {dump}");

    // The task finishes: the terminal fact is history, the entry stays
    // reopenable from the footer/detail.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskExited {
            task_id: "bg-1".into(),
            exit_code: Some(0),
            duration_ms: 192_000,
            ok: true,
            stopped: false,
            output: "all services up".into(),
        }),
    );
    println!("\n╔══════ background timeline (exited) 100x30 ══════╗");
    let dump = screen_dump(&mut s, 100, 30);
    print!("{dump}");
    assert!(
        !dump.contains("等待后台任务"),
        "no wait row appears after exit: {dump}"
    );
    assert!(
        s.background_task_labels
            .get("bg-1")
            .is_some_and(|c| !c.is_running() && c.ok == Some(true)),
        "the terminal task detail is retained for reopening"
    );
}

/// Hierarchical execution timeline: an assistant stage, the commands it ran,
/// then the next stage. Eyeball harness like the others:
///   cargo test -p leveler-tui --test visual_dump -- --ignored --nocapture
#[test]
#[ignore = "manual visual harness; run with --ignored --nocapture"]
fn visual_stage_timeline() {
    fn stage(s: &mut AppState, id: &str, text: &str) {
        reduce(
            s,
            Action::Runtime(RuntimeEvent::AssistantMessageStarted {
                message_id: MessageId::new(id.to_string()),
            }),
        );
        reduce(
            s,
            Action::Runtime(RuntimeEvent::AssistantTextDelta {
                message_id: MessageId::new(id.to_string()),
                delta: text.into(),
            }),
        );
        reduce(
            s,
            Action::Runtime(RuntimeEvent::AssistantMessageCompleted {
                message_id: MessageId::new(id.to_string()),
            }),
        );
    }
    fn cmd(s: &mut AppState, id: &str, args: &str, ok: bool, lines: usize, ms: u64) {
        reduce(
            s,
            Action::Runtime(RuntimeEvent::ToolCallStarted {
                id: ToolCallId::new(id),
                name: "run_command".into(),
                arguments: args.into(),
                parallel: false,
                model_step: None,
                answer_effect: None,
            }),
        );
        let preview = (0..lines)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        reduce(
            s,
            Action::Runtime(RuntimeEvent::ToolCallCompleted {
                id: ToolCallId::new(id),
                ok,
                preview,
                duration_ms: ms,
                applied_diff: None,
                exit_code: if ok { Some(0) } else { Some(1) },
                stop: None,
            }),
        );
    }

    let mut s = opened();
    s.transcript.push_user("检查一下服务状态".into());
    stage(
        &mut s,
        "p1",
        "HEAD 又动了，当前运行中的 api 可能还是旧进程。",
    );
    cmd(
        &mut s,
        "c1",
        r#"{"program":"make","args":["status"]}"#,
        true,
        9,
        200,
    );
    cmd(
        &mut s,
        "c2",
        r#"{"program":"make","args":["bogus"]}"#,
        false,
        3,
        2_700,
    );
    stage(&mut s, "p2", "提交历史已经回答了这个问题。");
    cmd(
        &mut s,
        "c3",
        r#"{"program":"make","args":["ps"]}"#,
        true,
        22,
        200,
    );
    cmd(
        &mut s,
        "c4",
        r#"{"program":"make","args":["logs","api"]}"#,
        true,
        8,
        200,
    );
    // The stage only becomes CLOSED history when the run moves on. A settled
    // but still-open group is not history, and must not claim a completed
    // summary while the model may issue another call.
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnAnswered));

    println!("\n╔══════ stage timeline 88x30 ══════╗");
    print!("{}", screen_dump(&mut s, 88, 30));
}

/// Manual harness for the interaction cards: the approval prompt, a
/// single-choice question (with the running call row above it), a
/// multi-question clarification, and a free-text question. Rendered with a
/// coloured theme, because the point is the visual weight of the rule, the
/// cursor and the input lane.
///   cargo test -p leveler-tui --test visual_dump visual_interaction_cards -- --ignored --nocapture
#[test]
#[ignore = "manual visual harness; run with --ignored --nocapture"]
fn visual_interaction_cards() {
    use leveler_client_protocol::{
        ApprovalId, ClarificationId, ClarificationQuestionKind, ToolCallId, UiApprovalRequest,
        UiClarificationQuestion, UiClarificationRequest, UiRole,
    };
    use leveler_tui::overlay::{ApprovalOverlay, ClarificationOverlay, Overlay};

    fn colored() -> AppState {
        let mut s = opened();
        s.theme = Theme::dark();
        s
    }
    fn ask(s: &mut AppState, id: &str, question: &str, options: &[&str]) {
        reduce(
            s,
            Action::Runtime(RuntimeEvent::ToolCallStarted {
                id: ToolCallId::new(id),
                name: "request_user_input".into(),
                arguments: serde_json::json!({
                    "question": question,
                    "options": options,
                })
                .to_string(),
                parallel: false,
                model_step: None,
                answer_effect: None,
            }),
        );
    }
    fn user(s: &mut AppState, text: &str) {
        reduce(
            s,
            Action::Runtime(RuntimeEvent::UserMessageAdded {
                message: leveler_client_protocol::UiMessage {
                    id: MessageId::new("u1"),
                    role: UiRole::User,
                    text: text.into(),
                    ordinal: None,
                    kind: None,
                    images: 0,
                    image_refs: Vec::new(),
                },
            }),
        );
    }

    // 1. Approval: the command is the thing being judged, so it is on screen.
    let mut s = colored();
    user(&mut s, "推送一下");
    s.overlay = Some(Overlay::Approval(Box::new(ApprovalOverlay::new(
        UiApprovalRequest {
            grant: None,
            requires_human_consent: false,
            id: ApprovalId::new("r1"),
            tool: "shell_command".into(),
            summary: String::new(),
            command: Some("git push origin main".into()),
            risks: vec!["将访问网络".into(), "修改远端仓库 origin".into()],
            reason_code: None,
            call_id: None,
            always_persists: true,
        },
    ))));
    println!("\n╔══════ approval card 100x24 ══════╗");
    print!("{}", screen_dump(&mut s, 100, 24));
    assert!(s.overlay.is_some());

    // 2. Single choice, with the running call row above the card.
    let question = "选择框弹出来了——上一条「弹个窗户」你想让我开哪个？";
    let options = [
        "CodeLeveler 桌面端（应用窗口）",
        "新终端窗口，运行 TUI",
        "本机目录（Finder 窗口）",
        "只是测试，什么都不用开",
    ];
    let mut s = colored();
    user(&mut s, "弹个窗户");
    ask(&mut s, "t1", question, &options);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ClarificationRequested {
            request: UiClarificationRequest::single(
                ClarificationId::new("c1"),
                question,
                options.iter().map(|o| (*o).to_string()).collect(),
            ),
        }),
    );
    println!("\n╔══════ single choice, live 100x24 ══════╗");
    print!("{}", screen_dump(&mut s, 100, 24));
    assert!(s.overlay.is_some());

    // 3. Multi question: the tab strip says where you are, the card asks the
    //    question you are on.
    let mut s = colored();
    user(&mut s, "配置一下");
    ask(&mut s, "t2", "需要你的选择", &[]);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ClarificationRequested {
            request: UiClarificationRequest {
                id: ClarificationId::new("c2"),
                question: "需要你的选择".into(),
                options: Vec::new(),
                questions: vec![
                    UiClarificationQuestion {
                        header: "数据策略".into(),
                        question: "未配置时不回退，还是保留 demo fallback？".into(),
                        kind: ClarificationQuestionKind::Multi,
                        options: vec![
                            "保留 demo fallback".into(),
                            "删除全部 mock".into(),
                            "保持现状".into(),
                        ],
                        allow_other: true,
                        min_choices: 1,
                        max_choices: None,
                    },
                    UiClarificationQuestion {
                        header: "验证范围".into(),
                        question: "要跑哪些测试？".into(),
                        kind: ClarificationQuestionKind::Multi,
                        options: vec!["单元测试".into(), "TUI 测试".into()],
                        allow_other: false,
                        min_choices: 0,
                        max_choices: None,
                    },
                ],
            },
        }),
    );
    println!("\n╔══════ multi question, live 100x24 ══════╗");
    print!("{}", screen_dump(&mut s, 100, 24));
    assert!(s.overlay.is_some());

    // 4. A picker the user opened themselves: the same rule, its own title.
    let mut s = colored();
    user(&mut s, "切一下模型");
    s.overlay = Some(Overlay::ModelPicker(Box::new(
        leveler_tui::overlay::SelectionModel::new(
            "选择模型",
            vec![
                leveler_tui::overlay::SelectionOption::new("deepseek/v3", "deepseek/v3")
                    .current(true),
                leveler_tui::overlay::SelectionOption::new("glm/5", "glm/5").recommended(true),
                leveler_tui::overlay::SelectionOption::new("kimi/k2", "kimi/k2"),
            ],
            false,
        ),
    )));
    println!("\n╔══════ model picker 100x24 ══════╗");
    print!("{}", screen_dump(&mut s, 100, 24));
    assert!(s.overlay.is_some());

    // 5. Free text: the answer's own plane, with the caret on it.
    let mut s = colored();
    user(&mut s, "补个信息");
    ask(&mut s, "t3", "把日志发我", &[]);
    let mut ov = ClarificationOverlay::new(UiClarificationRequest {
        id: ClarificationId::new("c3"),
        question: "把日志发我".into(),
        options: Vec::new(),
        questions: vec![UiClarificationQuestion {
            header: "补充要求".into(),
            question: "把日志发我".into(),
            kind: ClarificationQuestionKind::Text,
            options: Vec::new(),
            allow_other: false,
            min_choices: 0,
            max_choices: None,
        }],
    });
    ov.insert_text("runtime handover 之后");
    s.overlay = Some(Overlay::Clarification(Box::new(ov)));
    println!("\n╔══════ free text, live 100x24 ══════╗");
    print!("{}", screen_dump(&mut s, 100, 24));
    assert!(s.overlay.is_some());
}
