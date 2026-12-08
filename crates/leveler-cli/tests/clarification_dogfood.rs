//! Dogfood: a REAL runtime answers a multi-question clarification through the
//! REAL TUI reducer and renderer.
//!
//! The model is scripted (`MockServer`), everything between it and the screen
//! is production code: the agent's `request_user_input` call, the execution
//! clarifier, the app's channel bridge, the client protocol, the TUI reducer
//! and its renderer. The test drives the keys the design specifies and asserts
//! the composed answers reach the model.
//!
//! ```text
//! cargo test -p leveler-cli --test clarification_dogfood -- --nocapture
//! ```

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    ClientCommand, InteractiveRuntimeClient, RuntimeEvent, UiSessionSnapshot,
};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};
use leveler_tui::action::{Action, Effect};
use leveler_tui::overlay::Overlay;
use leveler_tui::reducer::reduce;
use leveler_tui::state::{AppState, Boot};
use leveler_tui::theme::Theme;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
// ratatui re-exports the same crossterm the TUI's `Action::Key` speaks.
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn isolate_global_config() {
    use std::sync::OnceLock;
    static EMPTY_HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = EMPTY_HOME.get_or_init(|| tempfile::tempdir().unwrap());
    // SAFETY: test-only process isolation; single-threaded setup before async work.
    unsafe {
        std::env::set_var("LEVELER_HOME", dir.path());
    }
}

fn sse(frames: Vec<String>) -> MockResponse {
    let mut body = String::new();
    for frame in frames {
        body.push_str("data: ");
        body.push_str(&frame);
        body.push_str("\n\n");
    }
    body.push_str("data: [DONE]\n\n");
    MockResponse::Sse { body }
}

/// The model asks three questions in one call: a single choice, a multi
/// choice with a minimum, and a free-text question.
fn clarify_call() -> MockResponse {
    let arguments = serde_json::json!({
        "question": "需要你的选择",
        "questions": [
            {
                "header": "数据策略",
                "question": "数据策略怎么定？",
                "kind": "single",
                "options": ["保留 demo fallback", "删除全部 mock", "保持现状"],
                "allow_other": true
            },
            {
                "header": "验证范围",
                "question": "需要跑哪些验证？",
                "kind": "multi",
                "options": ["单元测试", "TUI 测试", "workspace test"],
                "min_choices": 1
            },
            {
                "header": "未登录态",
                "question": "未登录时怎么展示？",
                "kind": "text"
            }
        ]
    });
    sse(vec![
        serde_json::json!({"choices": [{"delta": {"tool_calls": [{
            "index": 0, "id": "call-clarify",
            "function": {"name": "request_user_input", "arguments": arguments.to_string()}
        }]}}]})
        .to_string(),
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string(),
    ])
}

/// An interactive turn starts with the host-interaction pack active, but the
/// model may still ask for it explicitly. Enabling an already-active pack must
/// be a harmless no-op, so this round also locks that path.
fn capability_enable_call(id: &str) -> MockResponse {
    let arguments = serde_json::json!({ "action": "enable", "id": id });
    sse(vec![
        serde_json::json!({"choices": [{"delta": {"tool_calls": [{
            "index": 0, "id": "call-capability",
            "function": {"name": "capability", "arguments": arguments.to_string()}
        }]}}]})
        .to_string(),
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string(),
    ])
}

fn text(content: &str) -> MockResponse {
    sse(vec![
        serde_json::json!({"choices": [{"delta": {"content": content}, "finish_reason": "stop"}]})
            .to_string(),
    ])
}

fn tui_state(session: leveler_core::SessionId) -> AppState {
    AppState::new(
        Theme::no_color(),
        Boot {
            session_id: session,
            user: "dogfood".into(),
            version: "0.0.0".into(),
            show_welcome: false,
            draft_path: None,
            history_path: None,
            context_window: 200_000,
            locale: leveler_tui::Locale::Zh,
            untrusted_config: Vec::new(),
            model_notice: None,
            thinking: None,
        },
    )
}

/// A one-line tag for a runtime event, so a dogfood run says where it stopped.
fn short(event: &RuntimeEvent) -> String {
    let text = format!("{event:?}");
    text.split(['{', ' ', '('])
        .next()
        .unwrap_or("?")
        .to_string()
}

fn key(code: KeyCode) -> Action {
    Action::Key(KeyEvent::new(code, KeyModifiers::empty()))
}

fn frame(state: &mut AppState, label: &str) -> String {
    frame_at(state, label, 96, 30)
}

fn frame_at(state: &mut AppState, label: &str, width: u16, height: u16) -> String {
    let (w, h) = (width, height);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| leveler_tui::render::render(f, state))
        .unwrap();
    let buf = term.backend().buffer();
    let mut out = format!("\n===== {label} =====\n");
    for y in 0..h {
        let mut line = String::new();
        let mut x = 0u16;
        while x < w {
            let sym = buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" ");
            line.push_str(sym);
            x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
        }
        let line = line.trim_end();
        if !line.is_empty() {
            out.push_str(&format!("|{line}\n"));
        }
    }
    out
}

/// The delivered clarification's compact record, exactly once. The question is
/// the model's own prompt and the answer is what the TUI submitted, joined by
/// `→` on one row.
fn assert_summary(frame: &str) {
    assert_eq!(
        frame.matches("● 用户已回答 Agent 的问题：").count(),
        1,
        "the answered summary must appear exactly once:\n{frame}"
    );
    for pair in [
        "数据策略怎么定？ → 删除全部 mock",
        "需要跑哪些验证？ → 单元测试, TUI 测试",
        "未登录时怎么展示？ → 展示登录引导",
    ] {
        assert!(
            frame.contains(pair),
            "the record is missing {pair:?}:\n{frame}"
        );
    }
    assert!(
        !frame.contains("询问  需要你的选择"),
        "the old tool row is replaced by the record:\n{frame}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_multi_question_clarification_runs_end_to_end_from_the_agent_to_the_screen() {
    isolate_global_config();
    let server = MockServer::start(vec![
        // 0: the model asks for the capability the clarification tool needs.
        // On an interactive turn it is already active; this round proves the
        // redundant enable is accepted rather than needed.
        capability_enable_call("host_interaction"),
        // 1: the model asks the three questions.
        clarify_call(),
        // 2: the model answers after being handed the user's decisions.
        text("已按你的选择处理"),
    ])
    .await;
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("configs/providers")).unwrap();
    std::fs::create_dir_all(tmp.path().join("configs/models")).unwrap();
    std::fs::write(
        tmp.path().join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
            server.base_url()
        ),
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("configs/models/m.yaml"),
        r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities:
  streaming: true
  tool_calling: true
  parallel_tool_calls: false
  structured_output: true
  reasoning: false
  vision: false
limits:
  context_window: 131072
  reliable_context: 65536
  max_output_tokens: 2048
  max_tool_schema_bytes: 16384
  max_parallel_tool_calls: 1
compatibility:
  synthesize_tool_call_ids: true
  drop_unsupported_fields: true
"#,
    )
    .unwrap();
    let layout = Layout::from_parts(
        tmp.path().to_path_buf(),
        tmp.path().join("configs"),
        tmp.path().join("state"),
    );
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            // The dogfood drives an ordinary question-answering turn whose
            // terminal is the answer; it is explicitly Chat.
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("mock", "m");
    let session = app.create_session(&model, "dogfood").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app,
        model,
        PermissionProfile::Assisted,
        false,
    ));

    // The real runtime snapshot, the same one a connecting client receives.
    let snapshot: UiSessionSnapshot = client.snapshot(&session).await.unwrap();
    let mut state = tui_state(session.clone());
    reduce(
        &mut state,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snapshot }),
    );

    let mut rx = client.subscribe();
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "做一次数据策略调整".into(),
            attachments: vec![],
        })
        .await
        .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let mut drove = false;
    let mut sent_answers = false;
    // Requests made by the time the clarification reached the screen. A
    // capability enable round is legitimate; a request AFTER the question is
    // on screen is not.
    let mut requests_at_drive = 0usize;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(event)) => event,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("the runtime went quiet: {other:?}"),
        };
        // Every terminal a turn can reach; `TurnAnswered` is the one a
        // question-answering turn ends on.
        let completed = matches!(
            event,
            RuntimeEvent::TurnCompleted
                | RuntimeEvent::TurnAnswered
                | RuntimeEvent::TurnCompletedWithWarnings { .. }
                | RuntimeEvent::TurnFailed { .. }
                | RuntimeEvent::TurnCancelled
                | RuntimeEvent::TurnInterrupted
        );
        println!("[event] {}", short(&event));
        let clarification_delivered = matches!(
            &event,
            RuntimeEvent::ToolCallCompleted { id, .. } if id.as_str() == "call-clarify"
        );
        reduce(&mut state, Action::Runtime(event));

        // The tool result is the delivery boundary: as soon as the runtime
        // completes the clarification call, the compact record is history.
        if clarification_delivered {
            let delivered_frame = frame_at(&mut state, "clarification delivered", 120, 60);
            println!("{delivered_frame}");
            assert_summary(&delivered_frame);
        }

        let clarifying = matches!(&state.overlay, Some(Overlay::Clarification(_)));
        if clarifying && !drove {
            drove = true;
            requests_at_drive = server.request_count();
            // The wire carried all three questions, with their kinds.
            let tabs = match &state.overlay {
                Some(Overlay::Clarification(ov)) => ov.len(),
                _ => unreachable!(),
            };
            assert_eq!(tabs, 3, "three questions arrive as three tabs");
            println!("{}", frame(&mut state, "question 1/3"));
            assert!(
                frame(&mut state, "").contains("● 数据策略"),
                "the first tab is current"
            );

            // Answer the single choice by moving to the second option.
            reduce(&mut state, key(KeyCode::Down));
            println!("{}", frame(&mut state, "question 1: moved"));
            reduce(&mut state, key(KeyCode::Enter)); // → advances to the multi
            println!("{}", frame(&mut state, "question 2/3"));

            // The multi question has a minimum, so a bare Enter must refuse.
            let refused = reduce(&mut state, key(KeyCode::Enter));
            assert!(refused.is_empty(), "an unmet minimum must not submit");
            let refused_frame = frame(&mut state, "question 2: minimum refused");
            println!("{refused_frame}");
            assert!(
                refused_frame.contains("至少选择 1 项才能确认"),
                "{refused_frame}"
            );

            // Pick two of the three, then confirm.
            reduce(&mut state, key(KeyCode::Char(' ')));
            reduce(&mut state, key(KeyCode::Down));
            reduce(&mut state, key(KeyCode::Char(' ')));
            println!("{}", frame(&mut state, "question 2: two picked"));
            reduce(&mut state, key(KeyCode::Enter)); // → advances to the text question
            println!("{}", frame(&mut state, "question 3/3"));

            for c in "展示登录引导".chars() {
                reduce(&mut state, key(KeyCode::Char(c)));
            }
            println!("{}", frame(&mut state, "question 3: typed"));

            let effects = reduce(&mut state, key(KeyCode::Enter));
            let (request_id, answer) = effects
                .iter()
                .find_map(|e| match e {
                    Effect::SendInteraction {
                        command:
                            ClientCommand::AnswerClarification {
                                request_id, answer, ..
                            },
                        ..
                    } => Some((request_id.clone(), answer.clone())),
                    _ => None,
                })
                .expect("the last question submits the interaction");
            // What the user decided, in the order the tabs were shown.
            assert_eq!(
                answer,
                "数据策略: 删除全部 mock\n验证范围: 单元测试, TUI 测试\n未登录态: 展示登录引导"
            );
            // Exactly what the TUI's own effect loop does with it: the
            // request-id command rides a session envelope.
            client
                .issue(
                    session.clone(),
                    ClientCommand::AnswerClarification {
                        request_id,
                        answer,
                        session_id: Some(session.clone()),

                        attachments: Vec::new(),
                    },
                )
                .await
                .unwrap();
            sent_answers = true;
        }
        if completed {
            break;
        }
        assert!(
            !drove || server.request_count() == requests_at_drive || sent_answers,
            "the model was asked again while the clarification was unanswered"
        );
        assert!(
            tokio::time::Instant::now() < deadline,
            "the turn did not settle"
        );
    }
    assert!(drove, "the clarification never reached the TUI");
    assert!(sent_answers);

    // The agent's later prose must not overwrite the record: the terminal
    // frame still carries the answer summary, and only one of it.
    let settled_frame = frame_at(&mut state, "turn settled", 120, 60);
    println!("{settled_frame}");
    assert!(
        settled_frame.contains("已按你的选择处理"),
        "the agent continued after the answer:\n{settled_frame}"
    );
    assert_summary(&settled_frame);

    // Resume as a fresh client/view: the durable history is the only source
    // for the transcript, exactly as a reopened session loads it.
    let resumed_snapshot = client.snapshot(&session).await.unwrap();
    let mut resumed = tui_state(session.clone());
    let effects = reduce(
        &mut resumed,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: resumed_snapshot,
        }),
    );
    let query_id = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Send(ClientCommand::QuerySessionHistory {
                query_id: Some(query_id),
                ..
            }) => Some(query_id.clone()),
            _ => None,
        })
        .unwrap_or_else(leveler_client_protocol::CommandId::generate);
    resumed.history_query = Some(query_id.clone());
    let mut history_rx = client.subscribe_session(&session);
    client
        .issue(
            session.clone(),
            ClientCommand::QuerySessionHistory {
                session_id: session.clone(),
                query_id: Some(query_id.clone()),
            },
        )
        .await
        .unwrap();
    let loaded = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match history_rx.recv().await {
                Ok(event) => {
                    let ours = matches!(
                        &event,
                        RuntimeEvent::SessionHistoryLoaded {
                            query_id: Some(loaded_id),
                            session_id,
                            ..
                        } if loaded_id == &query_id && session_id == &session
                    );
                    if ours {
                        break event;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(error) => panic!("history stream ended: {error}"),
            }
        }
    })
    .await
    .expect("the resumed session loads its history");
    reduce(&mut resumed, Action::Runtime(loaded.clone()));
    assert!(
        resumed.overlay.is_none(),
        "a delivered question must not reopen on resume"
    );
    let resumed_frame = frame_at(&mut resumed, "resumed", 120, 60);
    println!("{resumed_frame}");
    assert_summary(&resumed_frame);

    // Replaying the same history again (reconnect / refresh) replaces the
    // transcript; it must not append a second summary.
    reduce(&mut resumed, Action::Runtime(loaded));
    let replayed_again = frame_at(&mut resumed, "replayed again", 120, 60);
    assert_summary(&replayed_again);

    // The model was actually handed the decisions: the request after the
    // answer carries the tool result, which is the composed answer.
    let bodies = server.request_bodies().await;
    assert!(
        bodies.len() >= 3,
        "disclosure, clarification, answer: {bodies:?}"
    );
    let second = bodies.last().expect("the answer-carrying request");
    for expected in ["删除全部 mock", "单元测试", "TUI 测试", "展示登录引导"] {
        assert!(
            second.contains(expected),
            "the model never saw {expected:?}: {second}"
        );
    }
    assert!(
        !second.contains("request_user_input") || second.contains("tool"),
        "the answer must come back as the tool result: {second}"
    );
}
