//! MindSpace Unified Architecture v5.0 — Batch A + S01 (D03) + S02 (D07) integration tests:
//! - M03 / V08: `[memory].capture_enabled = true` + `[mindspace].auto_capture = false`
//!   reconciles to disabled across all capture & status paths (0 automatic model requests).
//! - S01 / D03: `[memory].rollout = "off"` and `[mindspace].enabled = false` BOTH return
//!   `MemoryReadFailure::Disabled`; enabled-but-uninitialized returns `NotInitialized`;
//!   invalid binding returns `Unavailable`.
//! - S02 / D07: `read_note` / `memory show` enforces identical scope isolation to `memory list`:
//!   Project B cannot read Project A by known path, non-Bot CLI cannot read Bot private note,
//!   while trusted `read_note_as_owner` can inspect across scopes.

use std::path::Path;

use leveler_app::ConfigManager;
use leveler_app::memory::{MemoryReadFailure, MemoryRuntime};
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
};
use leveler_mindspace::model::{SpaceKind, now_utc_rfc3339};
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, init_space};
use leveler_project::Layout;

#[path = "support/isolated_env.rs"]
mod isolated_env;

fn write_cfg(home: &Path, body: &str) {
    std::fs::write(home.join("config.toml"), body).unwrap();
}

#[tokio::test]
async fn m03_s01_s02_unified_policy_capability_states_and_cross_scope_authorization() {
    let env = isolated_env::IsolatedTestEnv::init_process("v50-privacy-auth");
    let home = env.leveler_home().to_path_buf();
    let durable_root =
        std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".leveler-v5-test-tmp");
    std::fs::create_dir_all(&durable_root).unwrap();
    let base = tempfile::Builder::new()
        .prefix("v5-auth-")
        .tempdir_in(&durable_root)
        .unwrap();
    let vault = base.path().join("vault");
    let state = base.path().join("state");
    let proj_a = base.path().join("project-alpha");
    let proj_b = base.path().join("project-beta");
    std::fs::create_dir_all(&proj_a).unwrap();
    std::fs::create_dir_all(&proj_b).unwrap();
    std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&proj_a)
        .status()
        .unwrap();
    std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&proj_b)
        .status()
        .unwrap();

    // --- 1. S01 / D03: NotInitialized when enabled but Space not yet created ---
    write_cfg(
        &home,
        &format!(
            "[memory]\nrollout = \"active\"\n\n[mindspace]\nenabled = true\nvault_path = {:?}\nstate_path = {:?}\n",
            vault.display().to_string(),
            state.display().to_string(),
        ),
    );
    let layout_a = Layout::resolve(proj_a.clone(), None);
    let cfg = ConfigManager::load(layout_a.clone()).unwrap();
    let rt_a = MemoryRuntime::new(&layout_a, cfg);
    let (err_kind, _) = rt_a
        .read_note("06-Memory/General/nonexistent.md")
        .await
        .unwrap_err();
    assert_eq!(
        err_kind,
        MemoryReadFailure::NotInitialized,
        "enabled but uninitialized Space must report NotInitialized (S01/D03)"
    );
    assert_eq!(err_kind.as_code(), "not_initialized");

    // --- 2. S01 / D03: Disabled parity between `[mindspace].enabled = false` and `[memory].rollout = "off"` ---
    write_cfg(
        &home,
        &format!(
            "[memory]\nrollout = \"active\"\n\n[mindspace]\nenabled = false\nvault_path = {:?}\nstate_path = {:?}\n",
            vault.display().to_string(),
            state.display().to_string(),
        ),
    );
    let cfg_ms_off = ConfigManager::load(layout_a.clone()).unwrap();
    let rt_ms_off = MemoryRuntime::new(&layout_a, cfg_ms_off);
    let (err_ms_off, _) = rt_ms_off
        .read_note("06-Memory/General/nonexistent.md")
        .await
        .unwrap_err();
    assert_eq!(err_ms_off, MemoryReadFailure::Disabled);
    assert_eq!(err_ms_off.as_code(), "disabled");

    write_cfg(
        &home,
        &format!(
            "[memory]\nrollout = \"off\"\n\n[mindspace]\nenabled = true\nvault_path = {:?}\nstate_path = {:?}\n",
            vault.display().to_string(),
            state.display().to_string(),
        ),
    );
    let cfg_mem_off = ConfigManager::load(layout_a.clone()).unwrap();
    let rt_mem_off = MemoryRuntime::new(&layout_a, cfg_mem_off);
    let (err_mem_off, _) = rt_mem_off
        .read_note("06-Memory/General/nonexistent.md")
        .await
        .unwrap_err();
    assert_eq!(err_mem_off, MemoryReadFailure::Disabled);
    assert_eq!(err_mem_off.as_code(), "disabled");

    // --- 3. M03 / V08: `[memory].capture_enabled = true` + `[mindspace].auto_capture = false` -> disabled ---
    write_cfg(
        &home,
        &format!(
            "[memory]\nrollout = \"active\"\ncapture_enabled = true\nautomatic_dream_enabled = true\n\n[mindspace]\nenabled = true\nauto_capture = false\nauto_dream = false\nvault_path = {:?}\nstate_path = {:?}\n",
            vault.display().to_string(),
            state.display().to_string(),
        ),
    );
    let cfg_auto_off = ConfigManager::load(layout_a.clone()).unwrap();
    let rt_auto_off = MemoryRuntime::new(&layout_a, cfg_auto_off);
    assert!(
        !rt_auto_off.config().capture_enabled,
        "explicit mindspace.auto_capture=false must reconcile memory.capture_enabled to false (M03)"
    );
    assert!(
        !rt_auto_off.config().automatic_dream_enabled,
        "explicit mindspace.auto_dream=false must reconcile memory.automatic_dream_enabled to false (M03)"
    );

    // --- 4. S02 / D07: Cross-scope known-path read isolation (Global, Project A, Project B, Bot A) ---
    let ms_cfg = MindSpaceConfig::for_paths(vault.clone(), state.clone());
    let init = init_space(&ms_cfg, "v5-auth", SpaceKind::Personal).unwrap();
    let svc = MindSpaceService::open_existing(&ms_cfg, Some(&init.space_id)).unwrap();
    let now = now_utc_rfc3339();
    let actor = MemoryActor::user();

    let global_note = create_memory_note(
        &svc,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::General,
            "Global Canary",
            "GLOBAL_CANARY_V5_991",
        ),
        &actor,
        &now,
        false,
    )
    .unwrap()
    .path;

    let proj_a_note = create_memory_note(
        &svc,
        MemoryNoteDraft::new(
            MemoryScope::Project {
                project_key: leveler_app::memory::workspace::workspace_dir_name(&proj_a),
            },
            MemoryCategory::Decisions,
            "Alpha Secret",
            "ALPHA_CANARY_V5_772",
        ),
        &actor,
        &now,
        false,
    )
    .unwrap()
    .path;

    let bot_a_note = create_memory_note(
        &svc,
        MemoryNoteDraft::new(
            MemoryScope::Bot {
                bot_id: "bot_alpha".to_owned(),
            },
            MemoryCategory::General,
            "Bot Private",
            "BOT_ALPHA_CANARY_V5_334",
        ),
        &MemoryActor::new("bot:bot_alpha", "usr_local"),
        &now,
        false,
    )
    .unwrap()
    .path;

    write_cfg(
        &home,
        &format!(
            "[memory]\nrollout = \"active\"\n\n[mindspace]\nenabled = true\nspace_id = {:?}\nvault_path = {:?}\nstate_path = {:?}\n",
            init.space_id,
            vault.display().to_string(),
            state.display().to_string(),
        ),
    );
    let rt_a = MemoryRuntime::new(&layout_a, ConfigManager::load(layout_a.clone()).unwrap());
    let layout_b = Layout::resolve(proj_b.clone(), None);
    let rt_b = MemoryRuntime::new(&layout_b, ConfigManager::load(layout_b.clone()).unwrap());

    // Positive: Project A can read Global & Project A
    let ok_global = rt_a.read_note(&global_note).await.expect("Global readable");
    assert!(ok_global.content.contains("GLOBAL_CANARY_V5_991"));
    let ok_alpha = rt_a
        .read_note(&proj_a_note)
        .await
        .expect("Project A readable from A");
    assert!(ok_alpha.content.contains("ALPHA_CANARY_V5_772"));

    // Negative (D07-04/13): Project B CANNOT read Project A's note even with exact known Vault path!
    let (denied_cross_proj, _) = rt_b
        .read_note(&proj_a_note)
        .await
        .expect_err("Project B must be denied Project A's known path (S02/D07)");
    assert_eq!(denied_cross_proj, MemoryReadFailure::PermissionDenied);
    assert_eq!(denied_cross_proj.as_code(), "permission_denied");

    // Negative (D07-09/13): Non-Bot CLI CANNOT read Bot A's private note even with exact known path!
    let (denied_bot, _) = rt_a
        .read_note(&bot_a_note)
        .await
        .expect_err("non-Bot CLI must be denied Bot private note (S02/D07)");
    assert_eq!(denied_bot, MemoryReadFailure::PermissionDenied);

    // Positive (D07-40): Trusted owner management CAN inspect across all scopes
    let owner_bot = rt_a
        .read_note_as_owner(&bot_a_note)
        .await
        .expect("trusted owner management reads Bot note");
    assert!(owner_bot.content.contains("BOT_ALPHA_CANARY_V5_334"));
}
