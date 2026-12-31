//! MSM scope and identity security: global/project/Bot/Bot×Project isolation,
//! projectless sessions, forged frontmatter, and no cross-scope recall/file read.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use leveler_app::Application;
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, SpaceKind, StateStore, init_space};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_storage::{SessionIdentity, SessionRepository};
use leveler_test_support::{MockResponse, MockServer};

#[path = "support/isolated_env.rs"]
mod isolated_env;

fn config_home() -> &'static Path {
    use std::sync::OnceLock;
    static HOME: OnceLock<()> = OnceLock::new();
    HOME.get_or_init(|| {
        let env = isolated_env::IsolatedTestEnv::init_process("msm-scope");
        std::fs::write(
            env.leveler_home().join("config.toml"),
            r#"
[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
auto_capture = false
auto_dream = false
dream_min_pending = 99
idle_secs = 3600
recall_limit = 10
recall_max_bytes = 8192
"#,
        )
        .unwrap();
    });
    isolated_env::IsolatedTestEnv::init_process("msm-scope").leveler_home()
}

fn text_response(content: &str) -> MockResponse {
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": content}, "finish_reason": "stop"}]
    })
    .to_string();
    MockResponse::sse(&[&frame])
}

fn init_git_project(workspace: &Path, name: &str) {
    std::fs::create_dir_all(workspace).unwrap();
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(workspace)
        .status()
        .unwrap();
    assert!(status.success());
    let status = std::process::Command::new("git")
        .args([
            "config",
            "remote.origin.url",
            &format!("git@example.com:scope/{name}.git"),
        ])
        .current_dir(workspace)
        .status()
        .unwrap();
    assert!(status.success());
}

fn tool_call_response(id: &str, name: &str, arguments: serde_json::Value) -> MockResponse {
    let frame = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0,
        "id": id,
        "function": {"name": name, "arguments": arguments.to_string()}
    }]}}]})
    .to_string();
    let finish =
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string();
    MockResponse::sse(&[&frame, &finish])
}

fn write_model_configs(configs_dir: &Path, server: &MockServer) {
    std::fs::create_dir_all(configs_dir.join("providers")).unwrap();
    std::fs::create_dir_all(configs_dir.join("models")).unwrap();
    std::fs::write(
        configs_dir.join("providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
            server.base_url()
        ),
    )
    .unwrap();
    std::fs::write(
        configs_dir.join("models/m.yaml"),
        r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 4096, max_tool_schema_bytes: 65536, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#,
    )
    .unwrap();
}

struct Fixture {
    root: tempfile::TempDir,
    ms_config: MindSpaceConfig,
    space_id: String,
    server: MockServer,
}

async fn fixture() -> Fixture {
    let _ = config_home();
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    let root = tempfile::Builder::new()
        .prefix("msm-scope-")
        .tempdir_in(&target_tmp)
        .unwrap();
    let server = MockServer::start(vec![]).await;
    write_model_configs(&root.path().join("configs"), &server);
    let ms_config = MindSpaceConfig::for_paths(
        root.path().join("mindspace/vault"),
        root.path().join("mindspace/state"),
    );
    let space = init_space(&ms_config, "Scope", SpaceKind::Personal).unwrap();
    Fixture {
        root,
        ms_config,
        space_id: space.space_id,
        server,
    }
}

impl Fixture {
    fn bind_workspace(&self, workspace: &Path) -> String {
        let key = format!(
            "codeleveler:{}",
            leveler_app::memory::workspace::workspace_dir_name(workspace)
        );
        StateStore::open_existing(&self.ms_config.state_db_path())
            .unwrap()
            .bind_workspace(&key, &self.space_id)
            .unwrap();
        key
    }

    fn app(&self, workspace: &Path) -> Arc<Application> {
        let layout = Layout::from_parts(
            workspace.to_path_buf(),
            self.root.path().join("configs"),
            self.root.path().join("state"),
        );
        Arc::new(
            Application::assemble(layout)
                .unwrap()
                .with_collaboration(leveler_agent::CollaborationMode::Chat),
        )
    }
}

async fn remember(
    app: &Application,
    session: &SessionId,
    scope: &str,
    content: &str,
) -> Result<PathBuf, String> {
    app.memory()
        .remember_in_scope_for_session(Some(session.as_str()), scope, None, content, None)
        .await
        .map(|path| path.expect("saved path"))
}

async fn listing(app: &Application, session: &SessionId) -> Vec<String> {
    app.memory()
        .memory_entries(Some(session))
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.path)
        .collect()
}

async fn attach_bot(app: &Arc<Application>, session: &SessionId, bot_id: &str) {
    let db = app.open_database().await.unwrap();
    SessionRepository::new(&db)
        .set_identity(
            session,
            &SessionIdentity {
                kind: "bot".to_owned(),
                id: bot_id.to_owned(),
            },
            leveler_core::now(),
        )
        .await
        .unwrap();
}

async fn prompt_body(
    fixture: &Fixture,
    app: &Arc<Application>,
    session: &SessionId,
    query: &str,
) -> String {
    fixture.server.clear().await;
    fixture.server.push(text_response("ok")).await;
    let model = ModelRef::new("mock", "m");
    app.run_in_session(
        session,
        &model,
        PermissionProfile::Assisted,
        query,
        Arc::new(leveler_execution::AutoApprove),
        false,
        &mut |_| {},
        tokio_util::sync::CancellationToken::new(),
    )
    .await
    .unwrap();
    fixture
        .server
        .request_bodies()
        .await
        .last()
        .cloned()
        .expect("prompt body")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manual_fact_correction_requires_the_actual_session_scope() {
    let fixture = fixture().await;
    let workspace = fixture.root.path().join("editor");
    let other = fixture.root.path().join("other");
    init_git_project(&workspace, "editor");
    init_git_project(&other, "other");
    fixture.bind_workspace(&workspace);
    fixture.bind_workspace(&other);
    let app = fixture.app(&workspace);
    let second = fixture.app(&other);
    let model = ModelRef::new("mock", "m");
    let ordinary = app.create_session(&model, "ordinary").await.unwrap();
    let bot = app.create_session(&model, "bot").await.unwrap();
    let remote_bot = second
        .create_session(&model, "other project")
        .await
        .unwrap();
    attach_bot(&app, &bot, "bot-editor").await;
    attach_bot(&second, &remote_bot, "bot-editor").await;
    let memory = app.memory();
    let service =
        MindSpaceService::open_existing(&fixture.ms_config, Some(&fixture.space_id)).unwrap();
    for (owner, scope, text, denied) in [
        (
            &bot,
            "bot_project",
            "Bot color was indigo.",
            vec![ordinary.as_str(), remote_bot.as_str()],
        ),
        (
            &ordinary,
            "project",
            "Theme was teal.",
            vec![bot.as_str(), "missing-session"],
        ),
        (
            &ordinary,
            "global",
            "Language was English.",
            vec!["missing-session"],
        ),
    ] {
        let path = remember(&app, owner, scope, text).await.unwrap();
        let path = path.to_str().unwrap();
        let node = service.get_node(path).unwrap();
        let file = fixture.ms_config.vault_path.join(path);
        let initial = std::fs::read(&file).unwrap();
        for session in denied {
            for reference in [path, &node.node_id] {
                let outcome = memory
                    .update_memory_fact_for_session(Some(session), reference, text, "Unauthorized.")
                    .await;
                assert!(
                    outcome.is_err(),
                    "out-of-scope correction: {scope} {session} {outcome:?}"
                );
                assert_eq!(std::fs::read(&file).unwrap(), initial);
            }
        }
        let revised = format!("Revised {scope} preference.");
        let outcome = memory
            .update_memory_fact_for_session(Some(owner.as_str()), &node.node_id, text, &revised)
            .await
            .unwrap();
        assert!(outcome.applied(), "{outcome:?}");
        assert!(std::fs::read_to_string(&file).unwrap().contains(&revised));
        let outcome = memory
            .update_memory_fact_for_session(None, path, &revised, text)
            .await
            .unwrap();
        assert!(outcome.applied(), "{outcome:?}");
        assert!(std::fs::read_to_string(&file).unwrap().contains(text));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_a_and_b_are_isolated_and_frontmatter_cannot_widen_scope() {
    let fixture = fixture().await;
    let workspace_a = fixture.root.path().join("repo-a");
    let workspace_b = fixture.root.path().join("repo-b");
    init_git_project(&workspace_a, "repo-a");
    init_git_project(&workspace_b, "repo-b");
    let key_a = fixture.bind_workspace(&workspace_a);
    let key_b = fixture.bind_workspace(&workspace_b);
    let project_a = key_a.strip_prefix("codeleveler:").unwrap().to_owned();
    let project_b = key_b.strip_prefix("codeleveler:").unwrap().to_owned();
    let app_a = fixture.app(&workspace_a);
    let app_b = fixture.app(&workspace_b);
    let model = ModelRef::new("mock", "m");
    let session_a = app_a.create_session(&model, "project a").await.unwrap();
    let session_b = app_b.create_session(&model, "project b").await.unwrap();

    let global = "GLOBAL_FACT_ALPHA shared everywhere.";
    let fact_a = "PROJECT_A_FACT_ALPHA only repository a.";
    let fact_b = "PROJECT_B_FACT_BETA only repository b.";
    let path_global = remember(&app_a, &session_a, "global", global)
        .await
        .unwrap();
    let path_a = remember(&app_a, &session_a, "project", fact_a)
        .await
        .unwrap();
    let path_b = remember(&app_b, &session_b, "project", fact_b)
        .await
        .unwrap();
    let rel_a = path_a.to_string_lossy().replace('\\', "/");
    let rel_b = path_b.to_string_lossy().replace('\\', "/");
    assert!(
        rel_a.starts_with(&format!("06-Memory/Projects/{project_a}/")),
        "{rel_a}"
    );
    assert!(
        rel_b.starts_with(&format!("06-Memory/Projects/{project_b}/")),
        "{rel_b}"
    );

    let list_a = listing(&app_a, &session_a).await;
    assert!(list_a.contains(&rel_a), "{list_a:?}");
    assert!(list_a.contains(&path_global.to_string_lossy().replace('\\', "/")));
    assert!(
        !list_a.contains(&rel_b),
        "project A listing leaks B: {list_a:?}"
    );
    let list_b = listing(&app_b, &session_b).await;
    assert!(list_b.contains(&rel_b), "{list_b:?}");
    assert!(
        !list_b.contains(&rel_a),
        "project B listing leaks A: {list_b:?}"
    );

    // Unified search is scoped before returning hits.
    let hits_a = app_a
        .memory()
        .memory_search(Some(&session_a), "PROJECT_B_FACT_BETA", 5)
        .await
        .unwrap();
    assert!(hits_a.is_empty(), "project A search leaks B: {hits_a:?}");
    let hits_b = app_b
        .memory()
        .memory_search(Some(&session_b), "PROJECT_B_FACT_BETA", 5)
        .await
        .unwrap();
    assert!(!hits_b.is_empty(), "project B finds its own fact");

    // Prompt stable core memory contains only global + own project facts.
    let body_a = prompt_body(&fixture, &app_a, &session_a, "what do I prefer?").await;
    assert!(
        body_a.contains(global) && body_a.contains(fact_a),
        "{body_a}"
    );
    assert!(
        !body_a.contains(fact_b),
        "project A prompt leaks B: {body_a}"
    );
    let body_b = prompt_body(&fixture, &app_b, &session_b, "what do I prefer?").await;
    assert!(
        body_b.contains(global) && body_b.contains(fact_b),
        "{body_b}"
    );
    assert!(
        !body_b.contains(fact_a),
        "project B prompt leaks A: {body_b}"
    );

    // External edit adds `scope: global` / forged bot fields to a project-B
    // note: the directory layout remains the scope authority.
    let absolute_b = fixture.ms_config.vault_path.join(&rel_b);
    let original_b = std::fs::read_to_string(&absolute_b).unwrap();
    let forged = original_b.replacen(
        "mkp_type: memory",
        "mkp_type: memory\nscope: global\nbot_id: bot-alpha",
        1,
    );
    assert_ne!(forged, original_b);
    std::fs::write(&absolute_b, forged).unwrap();
    let service =
        MindSpaceService::open_existing(&fixture.ms_config, Some(&fixture.space_id)).unwrap();
    service.reconcile().unwrap();
    let list_a = listing(&app_a, &session_a).await;
    assert!(
        !list_a.contains(&rel_b),
        "forged frontmatter widened scope: {list_a:?}"
    );
    let body_a = prompt_body(&fixture, &app_a, &session_a, "forged scope?").await;
    assert!(
        !body_a.contains(fact_b),
        "forged scope reached A prompt: {body_a}"
    );
    let list_b = listing(&app_b, &session_b).await;
    assert!(
        list_b.contains(&rel_b),
        "project B keeps its note: {list_b:?}"
    );

    // Shared file tools obey the same project boundary as recall.
    fixture.server.clear().await;
    fixture
        .server
        .push(tool_call_response(
            "call_read_b",
            "read",
            serde_json::json!({ "path": absolute_b.to_string_lossy() }),
        ))
        .await;
    fixture.server.push(text_response("done")).await;
    let model = ModelRef::new("mock", "m");
    app_a
        .run_in_session(
            &session_a,
            &model,
            PermissionProfile::Assisted,
            "Read the other project's memory note.",
            Arc::new(leveler_execution::AutoApprove),
            false,
            &mut |_| {},
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
    let bodies = fixture.server.request_bodies().await;
    let denied = bodies
        .iter()
        .find(|body| body.contains("Memory read denied"))
        .unwrap_or_else(|| panic!("cross-project file read was not denied: {bodies:?}"));
    assert!(
        !denied.contains(fact_b),
        "denied read must not contain the other project's fact: {denied}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bot_scopes_follow_identity_and_project_switching() {
    let fixture = fixture().await;
    let workspace_a = fixture.root.path().join("repo-a");
    let workspace_b = fixture.root.path().join("repo-b");
    init_git_project(&workspace_a, "repo-a");
    init_git_project(&workspace_b, "repo-b");
    let key_a = fixture.bind_workspace(&workspace_a);
    let key_b = fixture.bind_workspace(&workspace_b);
    let project_a = key_a.strip_prefix("codeleveler:").unwrap().to_owned();
    let project_b = key_b.strip_prefix("codeleveler:").unwrap().to_owned();
    let app_a = fixture.app(&workspace_a);
    let app_b = fixture.app(&workspace_b);
    let model = ModelRef::new("mock", "m");
    let session_a = app_a.create_session(&model, "bot alpha a").await.unwrap();
    let session_ordinary = app_a.create_session(&model, "ordinary").await.unwrap();
    let session_beta = app_a.create_session(&model, "bot beta a").await.unwrap();
    let session_b = app_b.create_session(&model, "bot alpha b").await.unwrap();

    attach_bot(&app_a, &session_a, "bot-alpha").await;
    attach_bot(&app_b, &session_b, "bot-alpha").await;
    attach_bot(&app_a, &session_beta, "bot-beta").await;

    // Ordinary Agent may not write Bot scopes; Bot scopes stay path-owned.
    let refused = remember(&app_a, &session_ordinary, "bot", "ORDINARY_BOT_TRY").await;
    assert!(
        refused.is_err(),
        "ordinary agent wrote Bot scope: {refused:?}"
    );

    // J16: ordinary Agent and every Bot share the same Global memory scope;
    // Bot-private notes remain invisible to the ordinary Agent.
    let p_global = remember(
        &app_a,
        &session_ordinary,
        "global",
        "GLOBAL_SHARED_BOT_FACT",
    )
    .await
    .unwrap()
    .to_string_lossy()
    .replace('\\', "/");
    assert!(p_global.starts_with("06-Memory/Preferences/"), "{p_global}");
    let ordinary_list = listing(&app_a, &session_ordinary).await;
    assert!(ordinary_list.contains(&p_global), "{ordinary_list:?}");
    let p_bot_a = remember(&app_a, &session_a, "bot", "ALPHA_BOT_PRIVATE_FACT")
        .await
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    let p_bot_a_proj_a = remember(&app_a, &session_a, "bot_project", "ALPHA_PROJECT_A_FACT")
        .await
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    let p_bot_a_proj_b = remember(&app_b, &session_b, "bot_project", "ALPHA_PROJECT_B_FACT")
        .await
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    let p_beta = remember(&app_a, &session_beta, "bot", "BETA_BOT_PRIVATE_FACT")
        .await
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");

    assert!(
        p_bot_a.starts_with("06-Memory/Bots/bot-alpha/Preferences/"),
        "{p_bot_a}"
    );
    assert!(
        p_bot_a_proj_a.starts_with(&format!("06-Memory/Bots/bot-alpha/Projects/{project_a}/")),
        "{p_bot_a_proj_a}"
    );
    assert!(
        p_bot_a_proj_b.starts_with(&format!("06-Memory/Bots/bot-alpha/Projects/{project_b}/")),
        "{p_bot_a_proj_b}"
    );
    assert!(
        p_beta.starts_with("06-Memory/Bots/bot-beta/Preferences/"),
        "{p_beta}"
    );

    // Same Bot in project A: own private scope + A's Bot×Project note + Global.
    let list_a = listing(&app_a, &session_a).await;
    assert!(
        list_a.contains(&p_global),
        "Bot must share Global memory: {list_a:?}"
    );
    assert!(list_a.contains(&p_bot_a) && list_a.contains(&p_bot_a_proj_a));
    assert!(
        !list_a.contains(&p_bot_a_proj_b),
        "same Bot other project leaked: {list_a:?}"
    );
    assert!(
        !list_a.contains(&p_beta),
        "other Bot private leaked: {list_a:?}"
    );

    // Same Bot in project B: own private scope + B's Bot×Project note + Global.
    let list_b = listing(&app_b, &session_b).await;
    assert!(
        list_b.contains(&p_global),
        "Bot must share Global memory in B: {list_b:?}"
    );
    assert!(list_b.contains(&p_bot_a) && list_b.contains(&p_bot_a_proj_b));
    assert!(
        !list_b.contains(&p_bot_a_proj_a),
        "project A note leaked into B: {list_b:?}"
    );
    assert!(
        !list_b.contains(&p_beta),
        "other Bot leaked into B: {list_b:?}"
    );

    // The other Bot sees its own private scope and Global, never alpha's notes.
    let list_beta = listing(&app_a, &session_beta).await;
    assert!(list_beta.contains(&p_global), "{list_beta:?}");
    assert!(list_beta.contains(&p_beta));
    assert!(
        !list_beta.contains(&p_bot_a),
        "alpha private leaked to beta: {list_beta:?}"
    );
    assert!(
        !list_beta.contains(&p_bot_a_proj_a),
        "alpha project leaked to beta: {list_beta:?}"
    );
    assert!(
        !ordinary_list.contains(&p_bot_a) && !ordinary_list.contains(&p_beta),
        "ordinary Agent must not see Bot-private memory: {ordinary_list:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn projectless_or_ephemeral_session_sees_only_global_memory() {
    let fixture = fixture().await;
    let workspace_durable = fixture.root.path().join("repo-durable");
    std::fs::create_dir_all(&workspace_durable).unwrap();
    fixture.bind_workspace(&workspace_durable);
    let app_durable = fixture.app(&workspace_durable);
    let model = ModelRef::new("mock", "m");
    let session_durable = app_durable.create_session(&model, "durable").await.unwrap();
    let project_fact = "DURABLE_PROJECT_FACT_HIDDEN_FROM_EPHEMERAL";
    remember(&app_durable, &session_durable, "project", project_fact)
        .await
        .unwrap();

    // A system-temp workspace is ephemeral: no project scope exists.
    let throwaway = tempfile::tempdir().unwrap();
    fixture.bind_workspace(throwaway.path());
    let app_temp = fixture.app(throwaway.path());
    let session_temp = app_temp.create_session(&model, "throwaway").await.unwrap();
    let refused = remember(&app_temp, &session_temp, "project", "TEMP_PROJECT_TRY").await;
    assert!(
        refused.is_err(),
        "ephemeral session wrote project scope: {refused:?}"
    );
    let global_fact = "GLOBAL_FACT_KEPT_FOR_THROWAWAY_SESSION";
    let global_path = remember(&app_temp, &session_temp, "global", global_fact)
        .await
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    let list = listing(&app_temp, &session_temp).await;
    assert!(list.contains(&global_path), "{list:?}");
    assert!(
        list.iter().all(|path| !path.contains("Projects/")),
        "ephemeral listing includes project memory: {list:?}"
    );
    let hits = app_temp
        .memory()
        .memory_search(Some(&session_temp), "DURABLE_PROJECT_FACT", 5)
        .await
        .unwrap();
    assert!(
        hits.is_empty(),
        "ephemeral search leaked project memory: {hits:?}"
    );
    let body = prompt_body(&fixture, &app_temp, &session_temp, "what is global?").await;
    assert!(body.contains(global_fact), "{body}");
    assert!(
        !body.contains(project_fact),
        "ephemeral prompt leaked project memory: {body}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn projectless_bot_uses_its_private_memory_without_a_project_scope() {
    let fixture = fixture().await;
    let throwaway = tempfile::tempdir().unwrap();
    fixture.bind_workspace(throwaway.path());
    let app = fixture.app(throwaway.path());
    let model = ModelRef::new("mock", "m");
    let session_bot = app.create_session(&model, "projectless bot").await.unwrap();
    attach_bot(&app, &session_bot, "bot-solo").await;
    let session_ordinary = app.create_session(&model, "ordinary").await.unwrap();
    let session_other = app.create_session(&model, "other bot").await.unwrap();
    attach_bot(&app, &session_other, "bot-other").await;

    // A projectless Bot cannot write a project scope.
    let refused = remember(&app, &session_bot, "project", "SOLO_PROJECT_TRY").await;
    assert!(
        refused.is_err(),
        "projectless Bot wrote project memory: {refused:?}"
    );

    let fact = "SOLO_BOT_PRIVATE_FACT_ONLY_FOR_THIS_BOT";
    let path = remember(&app, &session_bot, "bot", fact)
        .await
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    assert!(
        path.starts_with("06-Memory/Bots/bot-solo/Preferences/"),
        "{path}"
    );

    // The Bot recalls its own private note in a projectless session.
    let listing_bot = listing(&app, &session_bot).await;
    assert!(listing_bot.contains(&path), "{listing_bot:?}");
    let bot_hits = app
        .memory()
        .memory_search(Some(&session_bot), "SOLO_BOT_PRIVATE_FACT", 5)
        .await
        .unwrap();
    assert!(
        bot_hits.iter().any(|hit| hit.path == path),
        "projectless Bot search missed its private fact: {bot_hits:?}"
    );

    // Ordinary Agent and another Bot neither list nor search it.
    assert!(!listing(&app, &session_ordinary).await.contains(&path));
    assert!(!listing(&app, &session_other).await.contains(&path));
    let other_hits = app
        .memory()
        .memory_search(Some(&session_other), "SOLO_BOT_PRIVATE_FACT", 5)
        .await
        .unwrap();
    assert!(other_hits.is_empty(), "{other_hits:?}");
    let ordinary_hits = app
        .memory()
        .memory_search(Some(&session_ordinary), "SOLO_BOT_PRIVATE_FACT", 5)
        .await
        .unwrap();
    assert!(ordinary_hits.is_empty(), "{ordinary_hits:?}");
    // An ordinary Agent prompt never carries the Bot's private fact.
    let ordinary_body = prompt_body(&fixture, &app, &session_ordinary, "what should I know?").await;
    assert!(!ordinary_body.contains(fact), "{ordinary_body}");

    // A Bot with a project still keeps its private Bot scope visible.
    let project_workspace = fixture.root.path().join("repo-bot");
    init_git_project(&project_workspace, "repo-bot");
    fixture.bind_workspace(&project_workspace);
    let app_project = fixture.app(&project_workspace);
    let session_with_project = app_project
        .create_session(&model, "bot with project")
        .await
        .unwrap();
    attach_bot(&app_project, &session_with_project, "bot-solo").await;
    let listing_project = listing(&app_project, &session_with_project).await;
    assert!(
        listing_project.contains(&path),
        "same Bot in a project must keep its private memory: {listing_project:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_turn_request_sequence_blocks_unauthorized_scopes_beyond_the_first_request() {
    let fixture = fixture().await;
    let workspace_a = fixture.root.path().join("repo-a");
    let workspace_b = fixture.root.path().join("repo-b");
    init_git_project(&workspace_a, "repo-a");
    init_git_project(&workspace_b, "repo-b");
    fixture.bind_workspace(&workspace_a);
    fixture.bind_workspace(&workspace_b);
    let app_a = fixture.app(&workspace_a);
    let app_b = fixture.app(&workspace_b);
    let model = ModelRef::new("mock", "m");
    let session_a = app_a.create_session(&model, "a").await.unwrap();
    let session_b = app_b.create_session(&model, "b").await.unwrap();
    let session_bot = app_a.create_session(&model, "bot").await.unwrap();
    attach_bot(&app_a, &session_bot, "bot-alpha").await;

    // Each statement starts with a long generic prefix so the derived file
    // name (first 48 stem characters) never contains the canary; any canary
    // in a request body is therefore leaked note content, not an echoed path.
    let fact_a = "Project A note keeps its own isolated fact canary FULLTURN_PROJECT_A_ONLY_CANARY for this session.";
    let fact_b = "Project B has a long descriptive note prefix that exceeds the filename stem limit and keeps its secret canary FULLTURN_PROJECT_B_SECRET_CANARY inside.";
    let fact_bot = "Bot private note also has a long descriptive prefix exceeding the filename stem limit and keeps its secret canary FULLTURN_BOT_PRIVATE_SECRET_CANARY inside.";
    let path_a = remember(&app_a, &session_a, "project", fact_a)
        .await
        .unwrap();
    let path_b = remember(&app_b, &session_b, "project", fact_b)
        .await
        .unwrap();
    let path_bot = remember(&app_a, &session_bot, "bot", fact_bot)
        .await
        .unwrap();

    // One turn with three tool rounds: read own project note (allowed), then
    // attempt the other project's note and the Bot's private note (denied).
    let abs_a = fixture.ms_config.vault_path.join(&path_a);
    let abs_b = fixture.ms_config.vault_path.join(&path_b);
    let abs_bot = fixture.ms_config.vault_path.join(&path_bot);
    fixture.server.clear().await;
    fixture
        .server
        .push(tool_call_response(
            "call_own",
            "read",
            serde_json::json!({ "path": abs_a.to_string_lossy() }),
        ))
        .await;
    fixture
        .server
        .push(tool_call_response(
            "call_other",
            "read",
            serde_json::json!({ "path": abs_b.to_string_lossy() }),
        ))
        .await;
    fixture
        .server
        .push(tool_call_response(
            "call_bot",
            "read",
            serde_json::json!({ "path": abs_bot.to_string_lossy() }),
        ))
        .await;
    fixture.server.push(text_response("done")).await;

    app_a
        .run_in_session(
            &session_a,
            &model,
            PermissionProfile::Assisted,
            "Check my project memory and nothing else.",
            Arc::new(leveler_execution::AutoApprove),
            false,
            &mut |_| {},
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();

    let bodies = fixture.server.request_bodies().await;
    assert!(
        bodies.len() >= 4,
        "expected the initial request plus tool-result follow-ups: {}",
        bodies.len()
    );
    // Automatic recall: even the first request only carries the session's own
    // scopes, never project B or another identity's Bot scope.
    assert!(
        !bodies[0].contains(fact_b) && !bodies[0].contains(fact_bot),
        "first request leaked cross-scope canary: {}",
        bodies[0]
    );
    // Full turn: every request in the sequence stays isolated. A leaked fact
    // would appear either in the denial tool result or in a later replay.
    for (index, body) in bodies.iter().enumerate() {
        assert!(
            !body.contains(fact_b),
            "request {index} leaked project B canary"
        );
        assert!(
            !body.contains(fact_bot),
            "request {index} leaked Bot private canary"
        );
    }
    assert!(
        bodies
            .iter()
            .any(|body| body.contains("Memory read denied")),
        "cross-scope read was not denied in the tool loop"
    );
    // The authorized own-scope fact is present in the isolated context.
    assert!(
        bodies.iter().all(|body| body.contains(fact_a)),
        "the session's own project fact must stay visible across the turn"
    );
}
