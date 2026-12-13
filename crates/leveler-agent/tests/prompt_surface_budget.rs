//! Fixed prompt-surface measurement.
//!
//! Numbers come from one production turn: `Executor::run` assembles control,
//! tools and the request projection. The estimator is
//! [`leveler_model::TokenEstimate`]. This file does not keep a second counter.
//!
//! The workspace is a self-contained fixture. User-level skills and agents
//! are pointed at an empty home. Search, browser
//! and image tools stay off: this pin is a non-vision model with no search key
//! and no browser handle. Production adds those packs only when the host
//! actually has them.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use leveler_agent::NoopSink;
use leveler_core::{EnvSnapshot, RequestId, ToolCallId};
use leveler_execution::{PermissionProfile, Workspace};
use leveler_model::{
    ContentPart, FinishReason, Message, ModelError, ModelEventStream, ModelProfile, ModelRef,
    ModelRequest, ModelResponse, ModelRuntime, PromptSegment, PromptSource, Role, TokenEstimate,
    TokenUsage, ToolCall, ToolDefinition, estimate_text, estimate_tokens,
    estimate_tool_definitions,
};
use leveler_tools::{CapabilityPacks, ToolContext, model_surface};
use tokio_util::sync::CancellationToken;

struct Script {
    responses: Mutex<VecDeque<ModelResponse>>,
    requests: Mutex<Vec<ModelRequest>>,
}

impl Script {
    fn new(responses: Vec<ModelResponse>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl ModelRuntime for Script {
    async fn generate(
        &self,
        _: ModelRequest,
        _: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        Err(ModelError::new(
            leveler_model::ModelErrorKind::Other,
            "inventory uses stream",
        ))
    }

    async fn stream(
        &self,
        request: ModelRequest,
        _: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        let delivering = request
            .messages
            .iter()
            .rev()
            .find(|message| message.role == Role::User)
            .is_some_and(|message| {
                message
                    .text_content()
                    .contains("this round is the delivery")
            });
        self.requests.lock().unwrap().push(request);
        let response = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .or_else(|| {
                // The runtime's delivery round after the goal resolves: this
                // inventory only needs the answer to exist.
                delivering.then(|| ModelResponse {
                    request_id: RequestId::generate(),
                    message: Message::text(Role::Assistant, "done"),
                    finish_reason: FinishReason::Stop,
                    usage: TokenUsage::default(),
                })
            })
            .expect("script exhausted");
        Ok(leveler_model::stream_from_response(response))
    }

    async fn profile(&self, model: &ModelRef) -> Result<ModelProfile, ModelError> {
        Ok(serde_json::from_value(serde_json::json!({
            "id": model.to_string(),
            "provider": model.provider,
            "model_id": model.model,
            "protocol": "openai_chat",
            "capabilities": {
                "streaming": true,
                "tool_calling": true,
                "parallel_tool_calls": true,
                "structured_output": false,
                "reasoning": false,
                "vision": false
            },
            "limits": {
                "context_window": 131072,
                "reliable_context": 65536,
                "max_output_tokens": 8192,
                "max_tool_schema_bytes": 65536,
                "max_parallel_tool_calls": 4
            },
            "reasoning": {"style": "none"}
        }))
        .unwrap())
    }
}

fn text(value: &str) -> ModelResponse {
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message::text(Role::Assistant, value),
        finish_reason: FinishReason::Stop,
        usage: TokenUsage::default(),
    }
}

fn tool_call(id: &str, name: &str, args: serde_json::Value) -> ModelResponse {
    ModelResponse {
        request_id: RequestId::generate(),
        message: Message {
            origin: None,
            role: Role::Assistant,
            content: vec![ContentPart::ToolCall {
                call: {
                    let (name, arguments) = leveler_test_support::normalize_tool_call(name, args);
                    ToolCall {
                        id: ToolCallId::new(id),
                        name,
                        arguments,
                    }
                },
            }],
            route: None,
        },
        finish_reason: FinishReason::ToolCalls,
        usage: TokenUsage::default(),
    }
}

fn project_fixture() -> tempfile::TempDir {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    std::fs::create_dir_all(root.join("crates/leveler-agent/src")).unwrap();
    std::fs::write(
        root.join("crates/leveler-agent/src/lib.rs"),
        "// Fixture.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("AGENTS.md"),
        "# Project rules\n\n## Testing\nTest changes before reporting completion.\n\n## Scope\nKeep edits within the requested scope.\n",
    )
    .unwrap();
    fixture
}

fn isolated_env(root: &Path, home: &Path) -> Arc<EnvSnapshot> {
    Arc::new(EnvSnapshot::new(
        [
            ("HOME".into(), home.as_os_str().to_os_string()),
            ("USERPROFILE".into(), home.as_os_str().to_os_string()),
            ("PATH".into(), std::env::var_os("PATH").unwrap_or_default()),
        ],
        root.to_path_buf(),
        std::env::temp_dir(),
    ))
}

/// Internal minimal baseline enables no optional packs. Full availability is the
/// mechanical intersection for a non-vision model with git, no search key and no browser.
fn packs(minimal_baseline: bool) -> CapabilityPacks {
    if minimal_baseline {
        CapabilityPacks::NONE
    } else {
        CapabilityPacks {
            code_intelligence: true,
            vcs: true,
            web_fetch: true,
            web_search: false,
            media: false,

            skills: true,
            browser: false,
            computer_use: false,
            native_actions: false,
        }
    }
}

fn registry(minimal_baseline: bool, env: Arc<EnvSnapshot>) -> leveler_tools::ToolRegistry {
    let capabilities = leveler_tools::Capabilities::in_process(env);
    let mut registry = model_surface(packs(minimal_baseline), &capabilities);
    leveler_agent::register_harness_controls(&mut registry);
    registry
}

fn executor(
    root: &Path,
    home: &Path,
    script: Arc<Script>,
    minimal_baseline: bool,
    goal: bool,
) -> leveler_agent::Executor {
    executor_with_mode(
        root,
        home,
        script,
        minimal_baseline,
        goal,
        PermissionProfile::Assisted,
    )
}

fn executor_with_mode(
    root: &Path,
    home: &Path,
    script: Arc<Script>,
    minimal_baseline: bool,
    goal: bool,
    mode: PermissionProfile,
) -> leveler_agent::Executor {
    let env = isolated_env(root, home);
    leveler_agent::Executor::new(
        script,
        Arc::new(registry(minimal_baseline, env.clone())),
        ToolContext::with_environment(Workspace::new(root).unwrap(), mode, env)
            .trust_all_definitions_for_tests(),
        ModelRef::new("mock", "m"),
        4,
    )
    .with_delegation(true)
    .with_goal_mode(goal)
}

fn split_tools(tools: &[ToolDefinition]) -> (u64, u64) {
    let mut description = TokenEstimate::new();
    let mut schema = TokenEstimate::new();
    for tool in tools {
        description.add_text(&tool.description);
        schema.add_tool(&tool.name);
        schema.add_tool(&tool.input_schema.to_string());
    }
    (description.tokens(), schema.tokens())
}

fn column(source: &PromptSource) -> &'static str {
    match source {
        PromptSource::ProjectRules { .. } | PromptSource::ScopedRule { .. } => "project",
        PromptSource::WorkspaceListing => "repo",
        PromptSource::SkillCatalog | PromptSource::AgentCatalog | PromptSource::Skill { .. } => {
            "catalog"
        }
        PromptSource::TurnFacts | PromptSource::ExecutionState | PromptSource::Resume => "runtime",
        PromptSource::BasePrompt
        | PromptSource::OperatingRules
        | PromptSource::FinalDelivery
        | PromptSource::GoalProtocol
        | PromptSource::AgentRole { .. }
        | PromptSource::AgentBrief
        | PromptSource::CommitTrailer
        | PromptSource::DelegationHint => "contract",
        _ => "other",
    }
}

fn report(case: &str, request: &ModelRequest) -> String {
    let mut out = String::new();
    let control = estimate_text(&request.control_context.text());
    let (desc, schema) = split_tools(&request.tools);
    let tools = estimate_tool_definitions(&request.tools);
    let messages = estimate_tokens(&request.messages);
    let projection = request
        .projection
        .as_ref()
        .map(|p| p.estimated_tokens())
        .unwrap_or(0);
    let mut columns = std::collections::BTreeMap::<&str, u64>::new();
    for segment in &request.control_context.blocks {
        *columns.entry(column(&segment.source)).or_default() += segment.token_estimate;
    }
    out.push_str(&format!(
        "CASE {case}\n  projection {projection}\n  control {control}\n  tools {tools} (description {desc} schema {schema})\n  messages {messages}\n  columns contract {} project {} repo {} catalog {} runtime {} other {}\n  tool_count {}\n  tools {}\n",
        columns.get("contract").copied().unwrap_or(0),
        columns.get("project").copied().unwrap_or(0),
        columns.get("repo").copied().unwrap_or(0),
        columns.get("catalog").copied().unwrap_or(0),
        columns.get("runtime").copied().unwrap_or(0),
        columns.get("other").copied().unwrap_or(0),
        request.tools.len(),
        request
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>()
            .join(","),
    ));
    let mut segments: Vec<&PromptSegment> = request.control_context.blocks.iter().collect();
    segments.sort_by_key(|segment| std::cmp::Reverse(segment.token_estimate));
    for segment in segments {
        out.push_str(&format!(
            "  SEG {:<22} {:<28} {:<24} {}\n",
            segment.name,
            format!("{:?}", segment.source)
                .chars()
                .take(28)
                .collect::<String>(),
            format!("{:?}", segment.authority),
            segment.token_estimate,
        ));
    }
    let mut ranked = request.tools.clone();
    ranked.sort_by_key(|tool| {
        std::cmp::Reverse(
            estimate_text(&tool.description) + estimate_text(&tool.input_schema.to_string()),
        )
    });
    for tool in ranked {
        let description = estimate_text(&tool.description);
        let mut schema_est = TokenEstimate::new();
        schema_est.add_tool(&tool.name);
        schema_est.add_tool(&tool.input_schema.to_string());
        out.push_str(&format!(
            "  TOOL {:<24} desc {:5} schema {:5} bytes_desc {}\n",
            tool.name,
            description,
            schema_est.tokens(),
            tool.description.len(),
        ));
    }
    const COACHING: &[&str] = &[
        "Prefer this",
        "Prefer ",
        "Use after",
        "Use before",
        "Do NOT",
        "Do not call",
        "when you should",
        "the moment",
        "Keep the work yourself",
        "before acting",
        "you must read",
        "instead of",
    ];
    for tool in &request.tools {
        for needle in COACHING {
            if tool.description.contains(needle) {
                out.push_str(&format!("  COACH {} contains {needle:?}\n", tool.name));
            }
        }
    }
    for segment in &request.control_context.blocks {
        for needle in COACHING {
            if segment.text.contains(needle) {
                out.push_str(&format!(
                    "  COACH segment {} contains {needle:?}\n",
                    segment.name
                ));
            }
        }
    }
    out
}

async fn capture(
    root: &Path,
    home: &Path,
    minimal_baseline: bool,
    goal: bool,
    prompt: &str,
    responses: Vec<ModelResponse>,
) -> ModelRequest {
    let script = Script::new(responses);
    executor(root, home, script.clone(), minimal_baseline, goal)
        .run(prompt, &mut |_| {}, &mut NoopSink, CancellationToken::new())
        .await
        .expect("turn");
    script.requests.lock().unwrap().remove(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn current_prompt_surface_inventory() {
    let fixture = project_fixture();
    let root = fixture.path().to_path_buf();
    assert!(
        root.join("AGENTS.md").is_file() || root.join("Agents.md").is_file(),
        "inventory measures the fixture project rules: {root:?}"
    );
    let home = tempfile::tempdir().unwrap();
    let simple = "What is 2+2?";
    let coding = "Read src/lib.rs, change one comment, and run the smallest check.";

    let chat = capture(&root, home.path(), false, false, simple, vec![text("4")]).await;
    let minimal_baseline = capture(&root, home.path(), true, false, simple, vec![text("4")]).await;
    let full_baseline = capture(&root, home.path(), false, false, coding, vec![text("done")]).await;
    let goal = capture(
        &root,
        home.path(),
        false,
        true,
        coding,
        vec![tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "done"}),
        )],
    )
    .await;

    let explorer_script = Script::new(vec![
        tool_call(
            "s1",
            "spawn_agent",
            serde_json::json!({
                "task": "Read one file and report what it exports.",
                "title": "read exports",
                "profile": "explorer",
                "run_in_background": false
            }),
        ),
        text("child report"),
        text("parent done"),
    ]);
    executor(&root, home.path(), explorer_script.clone(), false, false)
        .run(coding, &mut |_| {}, &mut NoopSink, CancellationToken::new())
        .await
        .expect("explorer spawn");
    let explorer = explorer_script
        .requests
        .lock()
        .unwrap()
        .iter()
        .find(|request| {
            request
                .tools
                .iter()
                .any(|tool| tool.name == "report_finding")
        })
        .cloned()
        .expect("explorer request");

    let worker_script = Script::new(vec![
        tool_call(
            "s1",
            "spawn_agent",
            serde_json::json!({
                "task": "Change one comment in the named file.",
                "title": "edit comment",
                "profile": "worker",
                "files": ["crates/leveler-agent/src/lib.rs"],
                "run_in_background": false
            }),
        ),
        text("child report"),
        text("parent done"),
    ]);
    executor(&root, home.path(), worker_script.clone(), false, false)
        .run(coding, &mut |_| {}, &mut NoopSink, CancellationToken::new())
        .await
        .expect("worker spawn");
    let worker = worker_script
        .requests
        .lock()
        .unwrap()
        .iter()
        .find(|request| {
            request
                .tools
                .iter()
                .any(|tool| tool.name == "report_finding")
                && request.tools.iter().any(|tool| tool.name == "edit")
        })
        .cloned()
        .expect("worker request");

    let reviewer_script = Script::new(vec![text("no defect")]);
    let reviewer_executor = executor(&root, home.path(), reviewer_script.clone(), false, false);
    let _ = reviewer_executor
        .run_reviewer_child(
            "rev-1".into(),
            "Judge the comment change.".into(),
            vec!["crates/leveler-agent/src/lib.rs".into()],
            std::time::Duration::ZERO,
            &mut |_| {},
            CancellationToken::new(),
        )
        .await;
    let reviewer = reviewer_script
        .requests
        .lock()
        .unwrap()
        .first()
        .cloned()
        .expect("reviewer request");

    let mut report_text = String::from(
        "CURRENT_PROMPT_SURFACE\n\
         pin: minimal_baseline=no optional packs; full_baseline=code_intelligence+vcs+web_fetch+skills; \
         web_search/browser/media off (no key, no browser handle, non-vision)\n\
         home: empty, so user-level skills and agents are not in these numbers\n\
         fixed = control + tools; messages are the turn input, not history growth\n\n",
    );
    let cases = [
        ("chat", &chat, 23_961_u64),
        ("minimal_baseline", &minimal_baseline, 19_715),
        ("full_baseline", &full_baseline, 23_961),
        // Preserve the existing maximum while using public fixture rules.
        ("goal", &goal, 24_484),
        ("explorer", &explorer, 13_820),
        ("worker", &worker, 19_762),
        ("reviewer", &reviewer, 13_850),
    ];
    for (name, request, baseline) in cases {
        report_text.push_str(&report(name, request));
        report_text.push('\n');
        assert!(request.projection.is_some(), "{name} has a projection");
        let fixed = estimate_text(&request.control_context.text())
            + estimate_tool_definitions(&request.tools);
        // Five percent, and at least 500 tokens, so a short copy edit does not
        // fail the gate and a few thousand tokens does.
        let slack = (baseline / 20).max(500);
        assert!(
            fixed <= baseline + slack,
            "{name} fixed context {fixed} exceeds baseline {baseline} + {slack}"
        );
        assert!(
            request.tools.iter().all(|tool| tool.name != "ask_user"),
            "{name} still advertises ask_user"
        );
    }
    // Discovery is independent of activation: the metadata index is present
    // even when `load_skill` is not on the surface.
    assert!(
        minimal_baseline
            .control_context
            .blocks
            .iter()
            .any(|segment| segment.name == "skill_index"),
        "the skill catalog is metadata and does not require load_skill"
    );
    assert!(
        minimal_baseline
            .tools
            .iter()
            .all(|tool| tool.name != "load_skill"),
        "the body tool stays gated behind the capability"
    );
    for (name, request) in [("explorer", &explorer), ("reviewer", &reviewer)] {
        for absent in ["request_user_input", "request_permissions", "spawn_agent"] {
            assert!(
                request.tools.iter().all(|tool| tool.name != absent),
                "{name} advertises {absent}"
            );
        }
    }
    let rules = chat
        .control_context
        .blocks
        .iter()
        .find(|segment| segment.name == "project_rules")
        .expect("project rules");
    assert!(
        rules.token_estimate <= 5_800,
        "project-rule delivery grew past the section budget: {}",
        rules.token_estimate
    );
    assert!(
        !rules.text.contains("sections NOT delivered"),
        "omitted sections are listed by read_project_rules"
    );
    let path = std::env::temp_dir().join("prompt-surface-current.txt");
    std::fs::write(&path, &report_text).unwrap();
    eprintln!("{report_text}\nWROTE {}", path.display());

    // The same measurement, machine-readable. This is the artifact a prompt
    // audit and a prompt A/B read: every block the model actually received with
    // its provenance, plus the tool surface beside it. Written only when asked
    // for, so an ordinary test run leaves nothing behind.
    let inventory = surface_inventory(
        &[
            ("chat", &chat),
            ("minimal_baseline", &minimal_baseline),
            ("full_baseline", &full_baseline),
            ("goal", &goal),
            ("explorer", &explorer),
            ("worker", &worker),
            ("reviewer", &reviewer),
        ],
        &root,
    );
    // A block with no recorded source, authority class, or lifecycle is a hole
    // in the audit trail: nothing later can say what it was or whether it was
    // allowed to be there. Production assembly must not produce one.
    let variants = inventory["variants"].as_array().expect("variants");
    assert!(!variants.is_empty());
    for variant in variants {
        let id = variant["id"].as_str().expect("variant id");
        let segments = variant["segments"].as_array().expect("segments");
        assert!(!segments.is_empty(), "{id} has no control blocks");
        assert!(
            segments.iter().any(|s| s["name"] == "base"),
            "{id} does not carry the base contract"
        );
        for segment in segments {
            let name = segment["name"].as_str().expect("segment name");
            assert_ne!(segment["source"], "unspecified", "{id}/{name} source");
            assert_ne!(
                segment["authority"], "unclassified",
                "{id}/{name} authority"
            );
            assert_ne!(segment["lifecycle"], "unknown", "{id}/{name} lifecycle");
            assert!(
                !segment["text"].as_str().expect("text").trim().is_empty(),
                "{id}/{name} is empty"
            );
        }
    }
    let digest = inventory["prompt_digest"].as_str().expect("digest");
    eprintln!("PROMPT_SURFACE_DIGEST {digest}");
    if let Some(out) = std::env::var_os("LEVELER_PROMPT_SURFACE_OUT") {
        let out = std::path::PathBuf::from(out);
        std::fs::write(
            &out,
            serde_json::to_string_pretty(&inventory).expect("inventory serializes"),
        )
        .expect("write prompt surface inventory");
        eprintln!("WROTE_SURFACE {}", out.display());
    }
}

/// Lowercase hex SHA-256 of a block of text.
fn sha256(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The text an identity digest is computed over.
///
/// The fixture assembles each turn in a fresh temporary directory, so the same
/// prompt reaches the model with a different `cwd` line every run. A digest that
/// moved with the temporary directory would report "the prompt changed" on every
/// capture and mean nothing. Only the workspace path is normalized; every
/// sentence the model reads is hashed as delivered.
fn identity_text(text: &str, workspace: &std::path::Path) -> String {
    let raw = workspace.display().to_string();
    let canonical = std::fs::canonicalize(workspace)
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| raw.clone());
    let mut out = text.replace(&canonical, "<workspace>");
    if canonical != raw {
        out = out.replace(&raw, "<workspace>");
    }
    out
}

/// Machine-readable inventory of the effective instruction environment.
///
/// Semantic identity, not byte identity: a segment's digest covers its text, a
/// tool's digest covers its description and input schema. The overall
/// `prompt_digest` therefore changes when the prompt changes and stays put when
/// an unrelated estimator constant does — an A/B that rebuilt a number must not
/// look like a prompt edit.
fn surface_inventory(
    variants: &[(&str, &ModelRequest)],
    workspace: &std::path::Path,
) -> serde_json::Value {
    let mut known_tools: Vec<String> = Vec::new();
    let mut out_variants = Vec::new();
    for (id, request) in variants {
        let mut identity = String::new();
        let mut segment_tokens = 0u64;
        let mut segments = Vec::new();
        for segment in &request.control_context.blocks {
            let text_sha = sha256(&segment.text);
            let identity_sha = sha256(&identity_text(&segment.text, workspace));
            segment_tokens = segment_tokens.saturating_add(segment.token_estimate);
            identity.push_str(&format!(
                "seg\u{1}{}\u{1}{}\u{1}{}\u{1}{}\u{1}{}\u{2}",
                segment.name,
                serde_json::to_string(&segment.source).expect("source"),
                serde_json::to_string(&segment.authority).expect("authority"),
                serde_json::to_string(&segment.lifecycle).expect("lifecycle"),
                identity_sha
            ));
            segments.push(serde_json::json!({
                "name": segment.name,
                "source": serde_json::to_value(&segment.source).expect("source"),
                "authority": serde_json::to_value(segment.authority).expect("authority"),
                "lifecycle": serde_json::to_value(segment.lifecycle).expect("lifecycle"),
                "stable": segment.stable,
                "authority_mismatch": segment.authority_mismatch,
                "tokens": segment.token_estimate,
                "chars": segment.text.chars().count(),
                "sha256": text_sha,
                "identity_sha256": identity_sha,
                "text": segment.text,
            }));
        }
        let mut tools = Vec::new();
        for tool in &request.tools {
            let schema_sha = sha256(&tool.input_schema.to_string());
            let description_sha = sha256(&tool.description);
            let mut estimate = TokenEstimate::new();
            estimate.add_tool_definition(tool);
            identity.push_str(&format!(
                "tool\u{1}{}\u{1}{}\u{1}{}\u{2}",
                tool.name, description_sha, schema_sha
            ));
            if !known_tools.iter().any(|name| name == &tool.name) {
                known_tools.push(tool.name.clone());
            }
            tools.push(serde_json::json!({
                "name": tool.name,
                "tokens": estimate.tokens(),
                "description_chars": tool.description.chars().count(),
                "description_sha256": description_sha,
                "schema_sha256": schema_sha,
                "description": tool.description,
            }));
        }
        let fixed_tokens = estimate_text(&request.control_context.text())
            + estimate_tool_definitions(&request.tools);
        out_variants.push(serde_json::json!({
            "id": id,
            "segment_tokens": segment_tokens,
            "tool_tokens": estimate_tool_definitions(&request.tools),
            "fixed_tokens": fixed_tokens,
            "variant_digest": sha256(&identity),
            "segments": segments,
            "tools": tools,
        }));
    }
    // The digest covers every variant's segment and tool identity, in delivery
    // order. It answers "is this the same prompt surface?" without carrying the
    // prose itself.
    let mut identity = String::new();
    for variant in &out_variants {
        identity.push_str(variant["id"].as_str().expect("id"));
        identity.push('\u{1}');
        identity.push_str(variant["variant_digest"].as_str().expect("digest"));
        identity.push('\u{2}');
    }
    serde_json::json!({
        "schema": "leveler.prompt_surface/1",
        "captured_from": "Executor::run with a scripted model: the real assembly path, no network",
        "prompt_digest": sha256(&identity),
        // Union across variants: the tools this build can register. A segment
        // that names a tool outside this list names something that does not
        // exist at all.
        "known_tools": known_tools,
        "variants": out_variants,
    })
}

/// Internal primitive baseline used to compare schema costs with the progressive
/// initial surface. This fixture is not a user-selectable product mode.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn initial_baseline_inventory() {
    let fixture = project_fixture();
    let root = fixture.path().to_path_buf();
    let home = tempfile::tempdir().unwrap();

    let initial_baseline = {
        let env = isolated_env(&root, home.path());
        let capabilities = leveler_tools::Capabilities::in_process(env.clone());
        let mut registry = model_surface(
            CapabilityPacks {
                vcs: true,
                ..CapabilityPacks::NONE
            },
            &capabilities,
        );
        leveler_agent::register_harness_controls_with(
            &mut registry,
            leveler_agent::HarnessControls::PROTOCOL_ONLY,
        );
        let script = Script::new(vec![text("done")]);
        leveler_agent::Executor::new(
            script.clone(),
            Arc::new(registry),
            ToolContext::with_environment(
                Workspace::new(&root).unwrap(),
                PermissionProfile::Assisted,
                env,
            )
            .trust_all_definitions_for_tests(),
            ModelRef::new("mock", "m"),
            4,
        )
        .with_delegation(false)
        .with_host_input(false)
        .with_goal_mode(false)
        .run(
            "Read src/lib.rs, change one comment, and run the smallest check.",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("initial_baseline turn");
        script.requests.lock().unwrap().remove(0)
    };

    let goal_initial_baseline = {
        let env = isolated_env(&root, home.path());
        let capabilities = leveler_tools::Capabilities::in_process(env.clone());
        let mut registry = model_surface(
            CapabilityPacks {
                vcs: true,
                ..CapabilityPacks::NONE
            },
            &capabilities,
        );
        leveler_agent::register_harness_controls_with(
            &mut registry,
            leveler_agent::HarnessControls::PROTOCOL_ONLY,
        );
        let script = Script::new(vec![tool_call(
            "g1",
            "update_goal",
            serde_json::json!({"status": "complete", "summary": "done"}),
        )]);
        leveler_agent::Executor::new(
            script.clone(),
            Arc::new(registry),
            ToolContext::with_environment(
                Workspace::new(&root).unwrap(),
                PermissionProfile::Assisted,
                env,
            )
            .trust_all_definitions_for_tests(),
            ModelRef::new("mock", "m"),
            4,
        )
        .with_delegation(false)
        .with_host_input(false)
        .with_goal_mode(true)
        .run(
            "Read src/lib.rs, change one comment, and run the smallest check.",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .expect("initial_baseline goal turn");
        script.requests.lock().unwrap().remove(0)
    };

    for (name, request) in [
        ("initial_baseline", &initial_baseline),
        ("initial_baseline_goal", &goal_initial_baseline),
    ] {
        eprintln!("{}", report(name, request));
    }
    for absent in [
        "save_agent",
        "save_skill",
        "spawn_agent",
        "request_user_input",
        "browser_act",
        "web_fetch",
        "find_symbol",
        "load_skill",
    ] {
        assert!(
            initial_baseline
                .tools
                .iter()
                .all(|tool| tool.name != absent),
            "initial primitive baseline must not carry {absent}"
        );
    }
    for present in ["read", "write", "edit", "command", "update_plan"] {
        assert!(
            initial_baseline
                .tools
                .iter()
                .any(|tool| tool.name == present),
            "initial primitive baseline must carry {present}"
        );
    }
    assert!(
        initial_baseline
            .tools
            .iter()
            .all(|tool| tool.name != "update_goal"),
        "update_goal is goal-mode only"
    );
    assert!(
        goal_initial_baseline
            .tools
            .iter()
            .any(|tool| tool.name == "update_goal"),
        "goal initial_baseline carries update_goal"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn progressive_initial_surface_inventory() {
    use leveler_agent::capability::{CapabilityDisclosure, CapabilityId, control_definition};
    let fixture = project_fixture();
    let root = fixture.path().to_path_buf();
    let home = tempfile::tempdir().unwrap();
    let available = vec![
        CapabilityId::Skills,
        CapabilityId::MultiAgent,
        CapabilityId::Skills,
        CapabilityId::CodeIntelligence,
        CapabilityId::Web,
        CapabilityId::Authoring,
        CapabilityId::HostInteraction,
    ];
    let disclosure =
        Arc::new(CapabilityDisclosure::new(available.clone(), available, vec![]).unwrap());
    let script = Script::new(vec![tool_call(
        "done",
        "update_goal",
        serde_json::json!({"status":"complete","summary":"done"}),
    )]);
    executor(&root, home.path(), script.clone(), false, true)
        .with_capabilities(Some(disclosure.clone()))
        .run(
            "Inspect a local source file.",
            &mut |_| {},
            &mut NoopSink,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let initial = script.requests.lock().unwrap().remove(0);
    let full = capture(
        &root,
        home.path(),
        false,
        true,
        "Inspect a local source file.",
        vec![tool_call(
            "done",
            "update_goal",
            serde_json::json!({"status":"complete","summary":"done"}),
        )],
    )
    .await;
    for required in [
        "read",
        "read_project_rules",
        "edit",
        "write",
        "command",
        "update_plan",
        "update_goal",
        "capability",
        "request_permissions",
    ] {
        assert!(
            initial.tools.iter().any(|tool| tool.name == required),
            "initial surface missing {required}"
        );
    }
    for role_only in ["ls", "find", "grep", "git_status", "git_diff"] {
        assert!(
            !initial.tools.iter().any(|tool| tool.name == role_only),
            "ordinary Chat/Goal surface must not advertise {role_only}"
        );
    }
    for retired in ["delete_file", "move_file"] {
        assert!(
            !initial.tools.iter().any(|tool| tool.name == retired),
            "retired {retired} must not be advertised"
        );
    }
    for deferred in ["get_task", "wait_task", "kill_task"] {
        assert!(
            !initial.tools.iter().any(|tool| tool.name == deferred),
            "a session with no background task must not carry {deferred}"
        );
    }
    for optional in [
        "find_symbol",
        "read_symbol",
        "find_references",
        "diagnostics",
        "blast_radius",
        "web_fetch",
        "web_search",
        "view_image",
        "load_skill",
        "browser_tab",
        "browser_act",
        "browser_inspect",
        "spawn_agent",
        "list_agents",
        "save_agent",
        "delete_agent",
        "save_skill",
        "delete_skill",
        "request_user_input",
    ] {
        assert!(
            !initial.tools.iter().any(|tool| tool.name == optional),
            "initial surface exposes {optional}"
        );
    }
    let catalog_tokens = estimate_text(&disclosure.catalog().to_string());
    let control_tokens = estimate_tool_definitions(&[control_definition()]);
    let schema_tokens = estimate_tool_definitions(&initial.tools);
    assert!(
        catalog_tokens + control_tokens < 1000,
        "capability discovery exceeded its budget"
    );
    // 19 (was 18): a Goal turn offers `get_goal_scope`, the on-demand reader
    // for the part of the effective acceptance set the prompt does not inline.
    // It replaces a silent truncation with a tool call, so the one added
    // definition buys back the scope the model would otherwise miss.
    // 20 (was 19): a Goal turn also offers `declare_scope`, the only writer of
    // the structured requirement set the completion gate enforces. Without it
    // the model can read the set but never record what the user asked for.
    // 22 (was 20): the Secret Broker pair (`secret_apply` / `secret_inspect`)
    // is part of the FIRST surface. A credential can be pasted into the first
    // message of a session; hiding the only safe way to use it behind a
    // capability the model has not enabled yet would leave the model holding
    // a reference it cannot act on.
    // 18 (was 23): the two command tools became one `command`, the patch tool
    // became `edit`, the background-task trio is deferred until a task
    // exists, and the three Secret Broker tools are capability-gated when no
    // host opts them in. The application host default-actives `secrets`
    // because a captured credential can arrive in the first message; this
    // fixture models the generic mechanism, not that product choice.
    // 11 (was 18): the general surface now carries only the four execution
    // primitives plus the rule/secret/plan/scope controls. The structured
    // read/search tools belong to roles that cannot run `command`.
    assert_eq!(initial.tools.len(), 11, "pinned initial surface changed");
    // 7000 (was 6800): the Goal completion contract now carries the
    // mechanical `verification` evidence field the runtime checks. That is
    // ~100 tokens on a surface already pinned; the alternative — a completion
    // claim the harness cannot check at all — costs more than it saves.
    // 7300 (was 7000): `update_goal` now also carries the per-requirement
    // `requirements` accounting that stops a model from completing the user's
    // enumerated scope with only part of it done. The field is only sent on a
    // completion claim; the schema text is the fixed part.
    // 7500 (was 7300): the `get_goal_scope` definition (about 140 tokens)
    // reads the acceptance requirements the prompt had to truncate. The
    // alternative is a model that cannot see the full effective scope at all;
    // keeping the budget at the old number would trade a real capability for
    // 140 tokens.
    // 8600 (was 7500): `declare_scope` — the only writer of the structured
    // requirement set the gate enforces — plus the op/field contract it must
    // describe. The definition is ~700 tokens; the alternative is a scope the
    // model can read but never declare, which is no scope at all.
    // 8750 (was 8600): the source key is now a nullable `required` member of
    // every declaration schema. DeepSeek honored `required` but ignored the
    // item-level `oneOf`, so first declarations omitted the source entirely;
    // requiring the key (with `null` as the span-only marker) costs ~117
    // tokens and cut missing-source declarations from 6/58 to 1/49 in the
    // paired A/B. A new field-sized surface is hundreds of tokens, so this
    // ceiling still rejects one.
    // 9200 (was 8750): `update_goal` now spells out yield, a user_decision
    // block, and the rule that a decision is asked before it is declared.
    // Those sentences are the cross-window and durable-question contract.
    // The initial tool count stays 20. Measured schema was 9045 tokens.
    //
    // The 9200 pin is withdrawn: the growth was not a new capability, it was
    // the same facts written twice inside one definition. The command tools'
    // descriptions restated their own `timeout_seconds`, `background`, and
    // `background_lifetime` docs, and `update_goal`'s status/blocked_kind
    // enums restated the prose above them. Removing the duplicate copy keeps
    // every fact (each now has one authoritative field description) and
    // measures 8542 tokens, so the fixed 8750 ceiling again holds.
    //
    // 8739 after the registered acceptance check: the check schema is part of
    // both declaration tools and `update_goal` carries its `check_call_id`
    // account field. Those are new structured capability, not restated prose,
    // and the declarative prose they replaced was trimmed to keep the ceiling.
    // The remaining headroom is small on purpose: a new field-sized surface
    // still needs its own budget decision.
    //
    // 8850 (was 8750): the same surface measured 8744 at `d2004fa7` (the
    // commit that set the 8750 pin) and 8804 at `a7cf1bc2`, a net +60 tokens.
    // The growth is capability and error prevention, not restated prose:
    //   * update_goal measures 268 tokens SMALLER: its duplicated prose was
    //     removed while `summary` and `status` state their contract in the
    //     field itself;
    //   * declare_scope +236: the 8-operation cap where the field is read,
    //     the frozen mechanical target on `amend`, and the different-user-
    //     words rule for `replace`/`waive` — each stated once, nowhere else;
    //   * run_command +63: the observed `sh`-as-`program` mistake and the
    //     `shell_command` alternative (`922051b7`);
    //   * apply_patch +30: the document is read only from `patch`.
    // Every addition answers an observed failure or a real contract, and the
    // new ceiling leaves 46 tokens of headroom — below a field-sized
    // addition, so its regression value stands.
    //
    // 9400 (was 8850): the Secret Broker pair adds 434 measured tokens
    // (9238 total). `secret_apply` is the only way a model can use a
    // credential it must never see, and `secret_inspect` is how it verifies
    // the write without reading the value. This is a new security capability,
    // not restated prose; 162 tokens of headroom keeps a field-sized addition
    // visible as a decision.
    // 9650 (was 9400): the one-time `effect` requirement kind and the
    // observed `command`/`cmd` confusion add measured surface. `effect`
    // records a user-requested one-shot action so a stale execution is not
    // repeated; the shell/run definitions state the field name and one
    // example because real sessions used `command` for `cmd`. The additions
    // are capability and error prevention, not restated prose. The 52-token
    // headroom again keeps a field-sized addition visible as a decision.
    //
    // 9650 unchanged: `declare_scope` now carries one complete operation
    // example (+39 measured tokens). Real GLM samples omitted the required
    // `op` discriminator on the first call in every sample; the example shows
    // the shape the model must copy. The remaining 13-token headroom is
    // deliberately kept small, so the next field-sized addition is a budget
    // decision rather than an unnoticed drift.
    // 9900 (was 9650): `secret_generate` adds a host-generated credential lane
    // (measured 9846). A model can now create a service password the host
    // keeps, deliver it to the person as an owner-only file, and use it
    // through the existing broker without ever receiving the value. The 54-
    // token headroom keeps the next field-sized addition a budget decision.
    // 10050 (was 9900): one `cwd` property on the requirement declaration
    // (measured 9980) makes a command's working directory part of its
    // execution identity, so a Test that passed in `src-tauri` is evidence
    // instead of a forced 29s rerun from the root. The kind-decision sentence
    // that prevents the effect/tests mischoice is shared by the same two
    // tools. 70 tokens of headroom keeps the next field-sized addition a
    // decision.
    // 11000 (was 10050): `declare_scope` separates the initial declaration
    // (`requirements`, the same kind/text/target shape as `commit_task`) from
    // scope mutation (`operations`, amend/replace/waive/restore). Measured
    // 10940. The previous 20-sample A/B had 6/10 `declare_scope` failures that
    // were shape errors (missing `op`/`text`, `kind: "add"`); the split removes
    // the discriminator from the add path and makes `kind`/`text` structural.
    // 60 tokens of headroom keeps the next field-sized addition a decision.
    // 11100 (was 11000): `capability` states its one conditional requirement
    // (`enable` needs `id`) in the schema instead of only in the runtime
    // refusal. Measured 11040; the alternative was a guaranteed refused call
    // and a wasted model round every time a model enables a pack. The 90-token
    // headroom keeps the next field-sized addition a decision.
    let tools_report = report("progressive_initial", &initial);
    eprintln!("{tools_report}");
    assert!(
        schema_tokens <= 11100,
        "initial schema grew beyond its fixed budget: {schema_tokens}\n{tools_report}"
    );
    assert!(initial.tools.len() < full.tools.len());
    eprintln!(
        "PROGRESSIVE_INITIAL_SURFACE initial_tool_count={} initial_schema_tokens={} catalog_tokens={} control_schema_tokens={} available_full_count={} full_schema_tokens={} fixed_request_tokens={}",
        initial.tools.len(),
        schema_tokens,
        catalog_tokens,
        control_tokens,
        full.tools.len(),
        estimate_tool_definitions(&full.tools),
        schema_tokens + estimate_text(&initial.control_context.text())
    );
}

/// FullAccess is authority, not a broadcast of every schema. It must not ask
/// or deny anything, but a capability the model has not enabled is still not
/// disclosed. Enabling is immediate and needs no approval.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_access_uses_the_progressive_initial_surface() {
    use leveler_agent::capability::{CapabilityDisclosure, CapabilityId};

    let fixture = project_fixture();
    let root = fixture.path().to_path_buf();
    let home = tempfile::tempdir().unwrap();
    let available = vec![
        CapabilityId::Skills,
        CapabilityId::MultiAgent,
        CapabilityId::Skills,
        CapabilityId::CodeIntelligence,
        CapabilityId::Web,
        CapabilityId::Authoring,
        CapabilityId::HostInteraction,
    ];
    let disclosure =
        Arc::new(CapabilityDisclosure::new(available.clone(), available, vec![]).unwrap());
    let script = Script::new(vec![
        tool_call(
            "enable",
            "capability",
            serde_json::json!({"action":"enable","id":"code_intelligence"}),
        ),
        tool_call(
            "done",
            "update_goal",
            serde_json::json!({"status":"complete","summary":"done"}),
        ),
    ]);
    executor_with_mode(
        &root,
        home.path(),
        script.clone(),
        false,
        true,
        PermissionProfile::FullAccess,
    )
    .with_capabilities(Some(disclosure))
    .run(
        "Inspect a local source file.",
        &mut |_| {},
        &mut NoopSink,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let requests = script.requests.lock().unwrap().clone();
    let names = |index: usize| {
        requests[index]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>()
    };
    for hidden in [
        "find_symbol",
        "read_symbol",
        "find_references",
        "diagnostics",
        "blast_radius",
        "web_fetch",
        "load_skill",
        "spawn_agent",
        "list_agents",
        "save_agent",
        "delete_agent",
        "save_skill",
        "delete_skill",
        "request_user_input",
    ] {
        assert!(
            !names(0).contains(&hidden),
            "FullAccess disclosed {hidden} before the model enabled its capability"
        );
    }
    for present in ["read", "edit", "command", "update_goal", "capability"] {
        assert!(
            names(0).contains(&present),
            "FullAccess lost the core tool {present}"
        );
    }
    assert!(
        names(1).contains(&"find_symbol"),
        "an enabled capability must reach the next request"
    );
    let segments = |index: usize| {
        requests[index]
            .control_context
            .blocks
            .iter()
            .map(|block| block.name.as_str())
            .collect::<Vec<_>>()
    };
    assert!(
        segments(0).contains(&"skill_index"),
        "FullAccess must still let the model discover a matching procedure"
    );
    assert!(
        !names(0).contains(&"load_skill"),
        "discovery does not expose the body tool"
    );
    for absent in [
        "agent_catalog",
        "multi_agent_hint",
        "skills_guidance",
        "multi_agent_guidance",
        "host_interaction_guidance",
    ] {
        assert!(
            !segments(0).contains(&absent),
            "FullAccess disclosed the {absent} block before its capability was enabled"
        );
    }
}
