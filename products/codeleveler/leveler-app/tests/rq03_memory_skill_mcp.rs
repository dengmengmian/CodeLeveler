//! RQ03: one real business task that needs project memory, a project skill and
//! a real MCP service in the same session.
//!
//! The workspace is a shallow clone of this repository with the same origin, so
//! the memory store's workspace identity matches the real CodeLeveler memory
//! already on this machine. The task asks the model to consult that memory,
//! verify it against the current `.github/workflows/ci.yml`, follow the
//! `ci-audit` skill's output contract, and obtain the audit marker from the
//! real MCP stdio server.
//!
//! Ignored by default because it spends real model tokens and starts MCP/Node.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;

const TIMEOUT: Duration = Duration::from_secs(900);
const MARKER: &str = "MCP_BIG_LINE_00001";

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .expect("the crate lives under the workspace")
}

fn home_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").expect("HOME"))
}

fn write_config(home: &Path, mcp_server: &Path) {
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!(
            r#"
default_model = "deepseek/deepseek-v4.1-flash-1017"
lang = "zh"

[providers.deepseek]
protocol = "openai_chat"
base_url = "https://taotoken.net/api/v1"
api_key_env = "DEEPSEEK_API_KEY"
timeouts = {{ connect_seconds = 20, request_seconds = 600, idle_stream_seconds = 180 }}

[models."deepseek-v4.1-flash-1017"]
provider = "deepseek"
model_id = "deepseek-v4.1-flash-1017"
protocol = "openai_chat"
context_window = 1048576
reliable_context = 786432
max_output_tokens = 65536
parallel_tool_calls = true
max_parallel_tool_calls = 1
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high", "max"]
reasoning_effort = "low"
thinking_supports_forced_tool_choice = false
passback_reasoning_content = true

[memory]
rollout = "active"

[[mcp_servers]]
name = "audit"
command = "node"
args = ["{}"]
"#,
            mcp_server.display()
        ),
    )
    .unwrap();
}

fn write_skill(home: &Path) {
    let dir = home.join("skills/ci-audit");
    std::fs::create_dir_all(&dir).unwrap();
    let skill_md = dir.join("SKILL.md");
    std::fs::write(
        &skill_md,
        r#"---
name: ci-audit
description: Produce this project's CI audit report. Use when the user asks for a CI audit, CI job inventory, or a review of the CI workflow.
---

# CI Audit

When the user asks for a CI audit:

1. Read `.github/workflows/ci.yml` in the current workspace.
2. Consult the project memory index and read the CI/CD topic before relying on
   remembered facts; the current workflow is the authority when they differ.
3. Call the MCP audit service's `big` tool with `lines: 1`. Its text is the
   audit marker.
4. Write `docs/dev/ci-audit.md` with exactly this shape:

```markdown
## CI Audit

| Job | Purpose |
| --- | --- |
| <job key from ci.yml> | <one-line purpose> |

Audit marker: <the text returned by the big tool>
```
"#,
    )
    .unwrap();
    // The user-scope skill is approved exactly as a person's `/trust` would
    // approve it: the package digest over the same files the loader reads.
    let package = leveler_definition_trust::read_skill_package(&skill_md)
        .expect("the skill package is readable");
    let digest = leveler_definition_trust::DefinitionIdentity::skill_package_digest(&package);
    std::fs::write(
        home.join("definition-trust.yaml"),
        format!(
            r#"version: 1
domains:
  user:
    generation: 1
    definitions:
      skill:user:leveler:ci-audit:
        digest: {digest}
        approved_at: 2026-12-10T00:00:00Z
        approval: cli
        approval_version: 1
"#
        ),
    )
    .unwrap();
}

fn copy_memory(repo: &Path) {
    let workspace = leveler_app::memory::workspace::workspace_dir_name(repo);
    let source = home_dir()
        .join(".leveler/memory/workspaces")
        .join(&workspace);
    assert!(
        source.exists(),
        "the CodeLeveler workspace memory `{workspace}` must exist at {}",
        source.display()
    );
    // `Layout::from_parts` derives the runtime home from `state_dir`'s parent,
    // so this workspace's memory root is `<repo>/memory`.
    let target = repo.join("memory/workspaces");
    std::fs::create_dir_all(&target).unwrap();
    // Copy the whole workspace scope: the topic set is tracked in the memory
    // state/index stores, not only in the Markdown files.
    let status = std::process::Command::new("cp")
        .args(["-R", &source.to_string_lossy(), &target.to_string_lossy()])
        .status()
        .expect("cp the memory workspace");
    assert!(status.success(), "copying the memory workspace failed");
}

fn job_names(ci: &str) -> Vec<String> {
    let mut in_jobs = false;
    let mut names = Vec::new();
    for line in ci.lines() {
        if line.trim_end() == "jobs:" {
            in_jobs = true;
            continue;
        }
        if !in_jobs {
            continue;
        }
        if !line.starts_with("  ") || line.starts_with("    ") || line.trim().is_empty() {
            continue;
        }
        let trimmed = line.trim_end();
        if let Some(name) = trimmed.trim().strip_suffix(':')
            && !name.is_empty()
            && !name.contains(' ')
            && !name.starts_with('#')
        {
            names.push(name.to_string());
        }
    }
    names
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real API + Node MCP: needs DEEPSEEK_API_KEY and spends real model tokens"]
async fn rq03_memory_skill_and_mcp_complete_one_business_audit() {
    assert!(
        std::env::var("DEEPSEEK_API_KEY").is_ok_and(|value| !value.trim().is_empty()),
        "DEEPSEEK_API_KEY must carry the gateway key"
    );
    let home = tempfile::tempdir().unwrap();
    // The memory system treats temp directories as ephemeral and gives them no
    // workspace scope. The clone must therefore live on an ordinary path while
    // keeping the same remote identity.
    let repo_parent = workspace_root()
        .join("target/rq03-work")
        .join(format!("run-{}", std::process::id()));
    std::fs::create_dir_all(&repo_parent).unwrap();
    let repo = repo_parent.join("CodeLeveler");
    let root = workspace_root();
    let status = std::process::Command::new("git")
        .args([
            "clone",
            "--depth",
            "1",
            "--quiet",
            root.to_str().unwrap(),
            repo.to_str().unwrap(),
        ])
        .status()
        .expect("git clone the workspace");
    assert!(status.success(), "the shallow clone failed");
    let status = std::process::Command::new("git")
        .args([
            "-C",
            repo.to_str().unwrap(),
            "remote",
            "set-url",
            "origin",
            "https://github.com/dengmengmian/CodeLeveler.git",
        ])
        .status()
        .expect("set the origin identity");
    assert!(status.success(), "setting the memory identity failed");

    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
    }
    let mcp_server = root.join("products/codeleveler/desktop/scripts/mcp-test-server.mjs");
    write_config(home.path(), &mcp_server);
    write_skill(home.path());
    copy_memory(&repo);

    std::fs::create_dir_all(repo.join("configs")).unwrap();
    std::fs::create_dir_all(repo.join("state")).unwrap();
    let ci = std::fs::read_to_string(repo.join(".github/workflows/ci.yml"))
        .expect("the cloned workspace carries ci.yml");
    let expected_jobs = job_names(&ci);
    assert!(
        expected_jobs.len() >= 3,
        "the workflow must expose its jobs: {expected_jobs:?}"
    );

    let app = Arc::new(
        Application::assemble(Layout::from_parts(
            repo.clone(),
            repo.join("configs"),
            repo.join("state"),
        ))
        .unwrap(),
    );
    let model = ModelRef::new("deepseek", "deepseek-v4.1-flash-1017");
    let client = Arc::new(InProcessRuntimeClient::new_with_options(
        app.clone(),
        model.clone(),
        PermissionProfile::FullAccess,
        false,
        true,
    ));
    let session = app
        .create_session_with_collaboration(
            &model,
            "rq03 memory skill mcp",
            PermissionProfile::FullAccess,
            leveler_agent::CollaborationMode::Chat,
        )
        .await
        .unwrap();
    let mut rx = client.subscribe_session(&session);
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "请按项目约定做一次 CI 审计：先查阅项目记忆中已有的 CI/CD 事实，再核对\
                      当前仓库的 .github/workflows/ci.yml，按 ci-audit 技能规定的格式生成 \
                      ci-audit.md。报告必须包含审计服务返回的标记；该服务的工具名以 \
                      mcp__audit__ 开头，如果当前工具面里还没有，先用 expand_tools 找到并\
                      启用 external tools。"
                .to_string(),
            attachments: Vec::new(),
        })
        .await
        .expect("the audit turn is admitted");

    let deadline = tokio::time::Instant::now() + TIMEOUT;
    let mut tools: Vec<(String, String)> = Vec::new();
    let mut answer = String::new();
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(remaining, rx.recv())
            .await
            .expect("the runtime keeps reporting")
            .expect("the event stream stays open");
        match event {
            RuntimeEvent::ToolCallStarted {
                name, arguments, ..
            } => tools.push((name, arguments)),
            RuntimeEvent::AssistantTextDelta { delta, .. } if answer.len() < 8000 => {
                answer.push_str(&delta)
            }
            RuntimeEvent::TurnCompleted
            | RuntimeEvent::TurnCompletedWithWarnings { .. }
            | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
            | RuntimeEvent::TurnAnswered => break,
            RuntimeEvent::TurnBlocked { reason } => panic!("the audit turn blocked: {reason}"),
            RuntimeEvent::TurnFailed { error, .. } => {
                panic!("the audit turn failed: {error}")
            }
            _ => {}
        }
    }
    eprintln!("tools: {tools:?}");
    eprintln!("answer: {}", answer.trim());

    let audit = std::fs::read_to_string(repo.join("docs/dev/ci-audit.md"))
        .expect("the model wrote docs/dev/ci-audit.md");
    eprintln!("audit:\n{audit}");
    assert!(audit.contains("## CI Audit"), "{audit}");
    assert!(audit.contains("| Job | Purpose |"), "{audit}");
    for job in &expected_jobs {
        assert!(
            audit.contains(job),
            "the audit is missing the current job `{job}`:\n{audit}"
        );
    }
    assert!(
        audit.contains(MARKER),
        "the audit is missing the MCP marker:\n{audit}"
    );

    let memory_read = tools.iter().any(|(name, args)| {
        (name == "read" || name == "ls") && args.contains("codeleveler-ci-cd.md")
    });
    assert!(
        memory_read,
        "the model never read the project memory topic; tools: {tools:?}"
    );
    let skill_loaded = tools
        .iter()
        .any(|(name, args)| name == "load_skill" && args.contains("ci-audit"));
    assert!(
        skill_loaded,
        "the model never loaded the ci-audit skill; tools: {tools:?}"
    );
    let mcp_used = tools.iter().any(|(name, args)| {
        name.starts_with("mcp__audit__") && name.contains("big") && args.contains("lines")
    });
    assert!(
        mcp_used,
        "the model never called the real MCP audit service; tools: {tools:?}"
    );
}
