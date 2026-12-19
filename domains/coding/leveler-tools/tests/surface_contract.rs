//! What a turn puts in front of the model, and what it does not.
//!
//! The surface is composed, not inherited: every tool is in a named category
//! with a stated condition. These tests hold that composition, and hold the
//! line that no condition is ever a judgement about the model or the task.

use leveler_tools::{CapabilityPacks, core_surface, default_registry, model_surface};

/// In-process capability handles: the composition under test is about which
/// tools exist, not about which host services back them.
fn caps() -> leveler_tools::Capabilities {
    leveler_tools::Capabilities::in_process(std::sync::Arc::new(
        leveler_core::environment().clone(),
    ))
}

/// The same handles plus a browser, since the browser pack — like the search
/// pack — composes nothing without the handle it is built from. Constructing
/// one starts no process and touches no browser.
fn caps_with_browser() -> leveler_tools::Capabilities {
    caps().with_browser(std::sync::Arc::new(leveler_browser::Browser::new(
        leveler_core::environment().clone(),
        std::env::temp_dir().join("leveler-surface-contract-profile"),
        None,
    )))
}

fn names(registry: &leveler_tools::ToolRegistry) -> Vec<String> {
    registry.definitions().into_iter().map(|d| d.name).collect()
}

/// The four general execution primitives are always registered. A host that
/// can offer nothing else still offers these, because they are what a coding
/// agent is. Read/search tools remain registered for read-only roles but are
/// not part of the general default surface (the agent's role projection owns
/// that decision).
#[test]
fn every_core_primitive_is_present_in_every_composition() {
    for packs in [CapabilityPacks::NONE, CapabilityPacks::ALL] {
        let registry = model_surface(packs, &caps());
        let got = names(&registry);
        for primitive in ["read", "edit", "write", "command"] {
            assert!(
                got.iter().any(|n| n == primitive),
                "{primitive} missing from {packs:?}"
            );
        }
        if packs == CapabilityPacks::ALL {
            for present in ["read", "command"] {
                assert!(
                    registry.get(present).is_some(),
                    "{present} is the read-only role's execution surface"
                );
            }
            for retired in [
                "grep",
                "find",
                "ls",
                "git_status",
                "git_diff",
                "git_history",
            ] {
                assert!(
                    registry.get(retired).is_none(),
                    "{retired} must be retired, not kept for read-only roles"
                );
            }
        }
        // The retired tools have no implementation to dispatch.
        for retired in [
            "apply_patch",
            "run_command",
            "shell_command",
            "delete_file",
            "move_file",
            "grep",
            "find",
            "ls",
            "git_status",
            "git_diff",
            "git_history",
        ] {
            assert!(registry.get(retired).is_none(), "{retired} must be gone");
            assert!(
                !got.iter().any(|n| n == retired),
                "{retired} must not be advertised"
            );
        }
    }
}

/// `command` can start a background task, so the tools that observe and stop
/// one travel with it. A task the caller cannot see or kill is an orphan.
#[test]
fn the_background_lifecycle_travels_with_the_command_primitive() {
    let registry = core_surface(&caps());
    let got = names(&registry);
    assert!(got.iter().any(|n| n == "command"));
    for lifecycle in ["get_task", "wait_task", "kill_task"] {
        assert!(
            got.iter().any(|n| n == lifecycle),
            "{lifecycle} must accompany command"
        );
    }
}

/// A pack is a real capability with a real precondition, and turning one off
/// removes exactly its own tools and nothing else.
#[test]
fn a_pack_is_independent_of_every_other_pack() {
    let all = names(&model_surface(CapabilityPacks::ALL, &caps_with_browser()));
    let without_browser = names(&model_surface(
        CapabilityPacks {
            browser: false,
            ..CapabilityPacks::ALL
        },
        &caps_with_browser(),
    ));
    let dropped: Vec<&String> = all
        .iter()
        .filter(|n| !without_browser.contains(n))
        .collect();
    assert_eq!(dropped.len(), 3, "only the browser pack moved: {dropped:?}");
    assert!(
        dropped.iter().all(|n| n.starts_with("browser_")),
        "{dropped:?}"
    );
}

/// The negative half of the surface, and why each name is on it. None of these
/// left because a model looked weak.
#[test]
fn the_removed_and_demoted_tools_stay_off_the_surface() {
    let got = names(&model_surface(CapabilityPacks::ALL, &caps_with_browser()));
    for absent in [
        "expand_tools",
        "replace",
        "delete_file",
        "move_file",
        "create_checkpoint",
        "restore_checkpoint",
        "create_skill",
        // The twelve narrow browser tools. They did not shrink because a model
        // looked weak: browser_tab, browser_act and browser_inspect cover every
        // one of them, so keeping an alias would be schema spent on a synonym.
        "browser_navigate",
        "browser_snapshot",
        "browser_click",
        "browser_drag",
        "browser_type",
        "browser_select",
        "browser_press",
        "browser_wait",
        "browser_tabs",
        "browser_dialog",
        "browser_console",
        "browser_screenshot",
    ] {
        assert!(
            !got.iter().any(|n| n == absent),
            "{absent} must not be model-visible"
        );
    }
}

/// A removed tool name must fail closed, not silently: the name is not
/// executable and is not replay-safe, so crash recovery stops for a human
/// instead of skipping a call it cannot re-run.
#[test]
fn a_removed_tool_name_fails_closed() {
    let registry = default_registry();
    for gone in [
        "replace",
        "expand_tools",
        "browser_navigate",
        "browser_click",
        "delete_file",
        "move_file",
    ] {
        assert!(registry.get(gone).is_none(), "{gone} must not dispatch");
        assert!(
            !registry.replay_is_side_effect_free(gone),
            "an unknown name must never be auto-replayed: {gone}"
        );
    }
}

/// The read-only role surface is `read` + `command`, with no write tools and
/// no background lifecycle. `command` earns its place because the role
/// ceiling makes the workspace unwritable at the OS boundary.
#[test]
fn a_read_only_role_gets_read_and_command_only() {
    let subset = default_registry().read_only_role_subset();
    for readable in ["read", "command"] {
        assert!(subset.get(readable).is_some(), "{readable} must survive");
    }
    for absent in ["edit", "write", "get_task", "wait_task", "kill_task"] {
        assert!(subset.get(absent).is_none(), "{absent} must not");
    }
}

/// The L1 base tools publish a closed schema and parse with the same shape:
/// an undeclared field is a contract error, never silently dropped.
#[test]
fn the_base_tool_schemas_are_closed() {
    let registry = default_registry();
    for name in ["read", "edit", "write", "command"] {
        let definition = registry
            .definitions()
            .into_iter()
            .find(|definition| definition.name == name)
            .unwrap_or_else(|| panic!("{name} must be advertised"));
        assert_eq!(
            definition.input_schema["additionalProperties"],
            serde_json::json!(false),
            "{name} must publish a closed input object"
        );
    }
}

/// No model-visible definition can mention a retired tool as a usable call.
/// Historical transcript rendering is a client concern, not a tool contract.
#[test]
fn no_model_visible_definition_names_a_retired_tool() {
    for definition in default_registry().definitions() {
        let text = format!("{} {}", definition.description, definition.input_schema);
        for retired in [
            "apply_patch",
            "run_command",
            "shell_command",
            "delete_file",
            "move_file",
            "grep",
            "find",
            "ls",
            "git_status",
            "git_diff",
            "git_history",
        ] {
            assert!(
                definition.name != retired,
                "a retired tool `{retired}` must not be advertised"
            );
            assert!(
                !text.contains(&format!("`{retired}`")),
                "{} must not name retired tool `{retired}` as a call",
                definition.name
            );
        }
    }
}

/// The file tools share one path vocabulary; only the command tool names a
/// working directory, which is a different concept.
#[test]
fn the_file_tools_share_one_path_vocabulary() {
    let registry = default_registry();
    let definition = |name: &str| {
        registry
            .definitions()
            .into_iter()
            .find(|definition| definition.name == name)
            .expect(name)
    };
    for name in ["read", "edit", "write"] {
        let properties = definition(name).input_schema["properties"]
            .as_object()
            .cloned()
            .expect("object schema");
        assert!(properties.contains_key("path"), "{name} takes `path`");
    }
    let command_properties = definition("command").input_schema["properties"]
        .as_object()
        .cloned()
        .expect("object schema");
    assert!(command_properties.contains_key("cwd"));
    assert!(!command_properties.contains_key("workdir"));
}
