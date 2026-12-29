//! Built-in tools (spec §18.3).

pub mod applied_diff;
mod blast_radius;
mod browser;
pub(crate) mod command_execution;
pub(crate) use command_execution::CommandExecution;
mod command;
mod computer;
#[cfg(target_os = "macos")]
mod computer_record;
mod diagnostics;
mod edit;
mod find_references;
mod find_symbol;
mod foreign_session;
mod go_test;
mod native;
mod read;
mod read_symbol;
mod rules;
mod secret_apply;
mod shell_guard;
pub use shell_guard::refuse_shell_script;
mod skills;
mod symbols;
mod task_control;
mod view_image;
mod web_fetch;
mod web_search;
mod write;

pub use blast_radius::BlastRadiusTool;
pub use browser::{BrowserActTool, BrowserInspectTool, BrowserTabTool};
pub use command::CommandTool;
pub use computer::{
    ComputerActTool, ComputerActionStatus, ComputerObserveTool, ComputerVerifyTool,
};
#[cfg(target_os = "macos")]
pub use computer_record::{ComputerRecordTool, RecordingActivity, RecordingEffect};
pub use diagnostics::DiagnosticsTool;
pub use edit::EditTool;
pub use find_references::FindReferencesTool;
pub use find_symbol::FindSymbolTool;
pub use foreign_session::{FOREIGN_SESSION_HISTORY_TOOL, ForeignSessionHistoryTool};
#[cfg(target_os = "macos")]
pub use leveler_cua::recording::RecordingState;
pub use native::{NativeActionTool, NativeCapabilitiesTool, NativeVerifyTool};
pub use read::ReadTool;
pub use read_symbol::ReadSymbolTool;
pub use rules::ReadProjectRulesTool;
pub use secret_apply::{
    SecretApplyTool, SecretGenerateTool, SecretInspectTool, record_secret_call_decision,
};
pub use skills::{
    DELETE_SKILL_TOOL, DeleteSkillTool, LoadSkillTool, SAVE_SKILL_TOOL, SKILL_AUTHORING_TOOLS,
    SaveSkillTool, is_skill_definition_write, skill_authoring_preflight,
};
pub use task_control::{GetTaskTool, KillTaskTool, WaitTaskTool, wait_interval};
pub use view_image::ViewImageTool;
pub use web_fetch::WebFetchTool;
pub use web_search::WebSearchTool;
pub use write::WriteTool;

use crate::tool::ToolError;

/// Deserialize schema-validated arguments into a typed input, mapping failure to
/// [`ToolError::InvalidArguments`].
pub fn parse_input<T: serde::de::DeserializeOwned>(
    tool: &str,
    input: serde_json::Value,
) -> Result<T, ToolError> {
    serde_json::from_value(input).map_err(|e| ToolError::InvalidArguments {
        tool: tool.to_string(),
        message: e.to_string(),
    })
}

/// Serialize a tool's input schema from its `schemars`-derived type, with every
/// reference expanded.
///
/// `schemars` 0.8 emits draft-07, which spells nested definitions `definitions`
/// and references them as `#/definitions/X`. Providers that validate tool
/// schemas against draft 2020-12 reject that outright — Moonshot/Kimi answers
/// `references must start with #/$defs/` — and we rewrite the spelling below
/// because every provider we target accepts `$defs` while the reverse is not true.
///
/// Spelling is not the whole problem, though: what a provider *does* with a
/// reference is its own invention, and Moonshot's is unusable. It refuses the
/// whole request when a reference has to be followed from inside another
/// reference (`detected infinite recursion without termination condition`) —
/// which is exactly `update_plan`, whose nested `PlanItem.status` is itself a
/// `schemars` reference — and, independently, when one points at a `oneOf`
/// (`save_skill.capability`) or at a definition that contains a nested `oneOf`.
/// No subset of reference usage survives those rules, so we send none: the
/// document is dereferenced and `$defs` is dropped with it. Tool schemas are
/// small, and expanding them is usually *smaller* than carrying the definitions.
///
/// The `$schema` key is dropped rather than bumped: a tool schema has no use for
/// it, and leaving a draft-07 declaration next to `$defs` would be self-contradictory.
///
/// A self-referential type has no finite expansion. Such a `$ref` is left where
/// it is, and `$defs` is kept for it to point at: a provider that refuses
/// references will refuse that schema, which is the honest outcome — the type
/// cannot be expressed for it at all.
///
/// Measured against the Kimi Coding endpoint on 2026-09-17: all 28 registered
/// tools are accepted once dereferenced.
pub fn schema_of<T: schemars::JsonSchema>() -> serde_json::Value {
    let mut schema =
        serde_json::to_value(schemars::schema_for!(T)).unwrap_or(serde_json::Value::Null);
    normalize_to_draft_2020_12(&mut schema);
    dereference(&mut schema);
    compact_schema_noise(&mut schema);
    schema
}

/// Remove provider-inert schema decoration that still costs input tokens on
/// every request: schemars type-name `title`s, `default: null` for optional
/// fields (absent already means null), single-branch `allOf` wrappers, and
/// `anyOf: [X, {"type":"null"}]` wrappers where `X` is a plain typed schema.
///
/// Every rewrite is semantics-preserving JSON Schema, so the same instance
/// validates before and after; the parser remains the second check for rules
/// JSON Schema cannot express. The provider-visible schema is the validation
/// schema (one source), so there is no second copy to drift.
fn compact_schema_noise(schema: &mut serde_json::Value) {
    let Some(map) = schema.as_object_mut() else {
        return;
    };
    map.remove("title");
    if map.get("default").is_some_and(serde_json::Value::is_null) {
        map.remove("default");
    }
    if let Some(serde_json::Value::Array(items)) = map.get("allOf")
        && items.len() == 1
        && let Some(inner) = items[0].as_object().cloned()
        && inner.keys().all(|key| !map.contains_key(key))
    {
        map.remove("allOf");
        for (key, child) in inner {
            map.insert(key, child);
        }
    }
    if let Some(serde_json::Value::Array(items)) = map.get("anyOf")
        && items.len() == 2
        && let Some(null_side) = items
            .iter()
            .position(|item| item.get("type") == Some(&serde_json::json!("null")))
        && let Some(inner) = items[1 - null_side].as_object().cloned()
        && inner
            .get("type")
            .and_then(serde_json::Value::as_str)
            .is_some()
        && inner.keys().all(|key| !map.contains_key(key))
    {
        let mut widened = inner;
        let ty = widened["type"].as_str().unwrap_or_default().to_string();
        widened.insert("type".to_string(), serde_json::json!([ty, "null"]));
        if let Some(serde_json::Value::Array(values)) = widened.get_mut("enum") {
            values.push(serde_json::Value::Null);
        }
        map.remove("anyOf");
        for (key, child) in widened {
            map.insert(key, child);
        }
    }
    // Recurse into child *schemas* only. `properties` (and `$defs` /
    // `patternProperties`) map arbitrary property names to schemas: a field
    // literally named `title` is a property, not a schema-title keyword, so
    // those maps are walked by value.
    for key in [
        "items",
        "additionalProperties",
        "not",
        "if",
        "then",
        "else",
        "contains",
        "propertyNames",
    ] {
        if let Some(child) = map.get_mut(key) {
            match child {
                serde_json::Value::Array(items) => items.iter_mut().for_each(compact_schema_noise),
                _ => compact_schema_noise(child),
            }
        }
    }
    for key in ["allOf", "anyOf", "oneOf"] {
        if let Some(serde_json::Value::Array(items)) = map.get_mut(key) {
            items.iter_mut().for_each(compact_schema_noise);
        }
    }
    for key in ["properties", "patternProperties", "$defs"] {
        if let Some(serde_json::Value::Object(children)) = map.get_mut(key) {
            children.values_mut().for_each(compact_schema_noise);
        }
    }
}

/// A schema whose input struct rejects fields it does not declare. The parser
/// carries `#[serde(deny_unknown_fields)]` on the same struct, so the published
/// contract and the accepted input are one shape: an undeclared field is an
/// error, not silently dropped.
pub fn closed_schema_of<T: schemars::JsonSchema>() -> serde_json::Value {
    let mut schema = schema_of::<T>();
    if let Some(object) = schema.as_object_mut() {
        object.insert(
            "additionalProperties".to_string(),
            serde_json::Value::Bool(false),
        );
    }
    schema
}

/// Rename the top-level `definitions` to `$defs`, drop `$schema`, and rewrite
/// every `#/definitions/…` reference to `#/$defs/…`.
///
/// Only a reference kept by [`dereference`] can survive this, but that one still
/// has to be spelled in the dialect the provider validates against.
fn normalize_to_draft_2020_12(schema: &mut serde_json::Value) {
    if let Some(object) = schema.as_object_mut() {
        object.remove("$schema");
        if let Some(defs) = object.remove("definitions") {
            object.insert("$defs".to_string(), defs);
        }
    }
    rewrite_refs(schema);
}

/// Replace every `$ref` with the definition it names, dropping `$defs` when
/// nothing points into it any more. See [`schema_of`] for why.
fn dereference(schema: &mut serde_json::Value) {
    let Some(defs) = schema.get("$defs").cloned() else {
        return;
    };
    expand_refs(schema, &defs, &mut Vec::new());
    if !has_ref(schema)
        && let Some(object) = schema.as_object_mut()
    {
        object.remove("$defs");
    }
}

/// Expand `value` in place if it is a reference, then recurse into whatever it
/// became.
fn expand_refs(value: &mut serde_json::Value, defs: &serde_json::Value, open: &mut Vec<String>) {
    if let Some(expanded) = expanded_ref(value, defs, open) {
        *value = expanded;
        return;
    }
    match value {
        serde_json::Value::Object(map) => map.values_mut().for_each(|v| expand_refs(v, defs, open)),
        serde_json::Value::Array(items) => {
            items.iter_mut().for_each(|v| expand_refs(v, defs, open))
        }
        _ => {}
    }
}

/// The definition `value` names, with `value`'s own sibling keywords merged over
/// it (2020-12 applies both, the sibling more specifically). `None` when `value`
/// is not a reference, names nothing, or names something already open — the last
/// being the cycle [`dereference`] must leave alone.
fn expanded_ref(
    value: &serde_json::Value,
    defs: &serde_json::Value,
    open: &mut Vec<String>,
) -> Option<serde_json::Value> {
    let map = value.as_object()?;
    let name = map
        .get("$ref")?
        .as_str()?
        .strip_prefix("#/$defs/")?
        .to_string();
    if open.contains(&name) {
        return None;
    }
    let mut merged = defs.get(&name)?.clone();
    if let Some(object) = merged.as_object_mut() {
        for (key, child) in map {
            if key != "$ref" {
                object.insert(key.clone(), child.clone());
            }
        }
    }
    open.push(name);
    expand_refs(&mut merged, defs, open);
    open.pop();
    Some(merged)
}

fn has_ref(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(map) => map.contains_key("$ref") || map.values().any(has_ref),
        serde_json::Value::Array(items) => items.iter().any(has_ref),
        _ => false,
    }
}

/// Recursively repoint `$ref` strings from the draft-07 path to the 2020-12 one.
fn rewrite_refs(value: &mut serde_json::Value) {
    const OLD: &str = "#/definitions/";
    const NEW: &str = "#/$defs/";
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                if key == "$ref"
                    && let Some(reference) = child.as_str()
                    && let Some(rest) = reference.strip_prefix(OLD)
                {
                    *child = serde_json::Value::String(format!("{NEW}{rest}"));
                    continue;
                }
                rewrite_refs(child);
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(rewrite_refs),
        _ => {}
    }
}

/// A process-unique counter for uniquely-named temp dirs in tests (avoids
/// pulling in rand/time).
#[cfg(test)]
pub(crate) fn test_ordinal() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}

/// A [`crate::tool::ToolContext`] over an existing directory. The shared
/// construction for tool tests; use [`test_ctx`] when the test does not
/// already own a directory.
#[cfg(test)]
pub(crate) fn test_ctx_in(
    dir: &std::path::Path,
    profile: leveler_execution::PermissionProfile,
) -> crate::tool::ToolContext {
    crate::tool::ToolContext::new(leveler_execution::Workspace::new(dir).unwrap(), profile)
}

/// A [`crate::tool::ToolContext`] over a fresh unique temp dir, optionally
/// pre-seeded with `(relative path, content)` files. Returns the dir so tests
/// can inspect or mutate the workspace behind the tool's back.
#[cfg(test)]
pub(crate) fn test_ctx(
    profile: leveler_execution::PermissionProfile,
    files: &[(&str, &str)],
) -> (crate::tool::ToolContext, std::path::PathBuf) {
    // Pid-qualified: the ordinal restarts at 0 each run, and a stale dir from
    // a previous run would leak files into this workspace.
    let dir = std::env::temp_dir().join(format!(
        "leveler-ctx-{}-{}",
        std::process::id(),
        test_ordinal()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (rel, content) in files {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, content).unwrap();
    }
    (test_ctx_in(&dir, profile), dir)
}

/// A context under V2 Auto (the effect-oriented policy). Ordinary writes are
/// not workspace-fenced; sensitive/trust paths still are.
#[cfg(test)]
pub(crate) fn test_ctx_effect_auto(
    files: &[(&str, &str)],
) -> (crate::tool::ToolContext, std::path::PathBuf) {
    let (ctx, dir) = test_ctx(leveler_execution::PermissionProfile::Assisted, files);
    let ctx = ctx.with_permission_profile(
        leveler_execution::SharedPermissionProfile::new_with_contract(
            leveler_execution::PermissionContract::V2,
            leveler_execution::PermissionProfile::Assisted,
        ),
    );
    (ctx, dir)
}

/// In-process capability handles for tool tests: a fresh language-server pool
/// and background registry, no store, no browser.
#[cfg(test)]
pub(crate) fn test_capabilities() -> crate::capabilities::Capabilities {
    crate::capabilities::Capabilities::in_process(std::sync::Arc::new(
        leveler_core::environment().clone(),
    ))
}

/// The shared command runtime for tool tests.
#[cfg(test)]
pub(crate) fn test_commands() -> std::sync::Arc<CommandExecution> {
    let capabilities = test_capabilities();
    std::sync::Arc::new(CommandExecution::new(
        capabilities.background_tasks,
        capabilities.artifact_store,
    ))
}

#[cfg(test)]
mod schema_tests {
    use super::schema_of;

    #[derive(schemars::JsonSchema)]
    #[allow(dead_code)]
    struct Item {
        step: String,
    }

    #[derive(schemars::JsonSchema)]
    #[allow(dead_code)]
    struct Args {
        plan: Vec<Item>,
    }

    #[derive(schemars::JsonSchema)]
    #[serde(rename_all = "snake_case")]
    #[allow(dead_code)]
    enum Status {
        Pending,
        InProgress,
    }

    #[derive(schemars::JsonSchema)]
    #[allow(dead_code)]
    struct Step {
        /// What the step is doing.
        status: Status,
        owner: Assignee,
    }

    #[derive(schemars::JsonSchema)]
    #[allow(dead_code)]
    struct Assignee {
        name: String,
    }

    #[derive(schemars::JsonSchema)]
    #[allow(dead_code)]
    struct PlanArgs {
        plan: Vec<Step>,
        backup: Assignee,
    }

    /// A recursive type has no finite expansion, so `dereference` must leave its
    /// reference alone — and then the `$defs` it points into has to stay, or the
    /// schema would name a definition that is no longer there.
    #[derive(schemars::JsonSchema)]
    #[allow(dead_code)]
    struct Node {
        children: Vec<Node>,
    }

    #[derive(schemars::JsonSchema)]
    #[allow(dead_code)]
    struct OptionalShape {
        /// note
        #[serde(default)]
        note: Option<String>,
        #[serde(default)]
        mode: Option<Status>,
        #[serde(default)]
        items: Option<Vec<String>>,
    }

    /// Type-name titles, `default: null`, single-branch `allOf`, and nullable
    /// `anyOf` wrappers cost wire bytes and validate identically without them.
    #[test]
    fn schema_noise_is_compacted_without_changing_validation() {
        let schema = schema_of::<OptionalShape>();
        let text = serde_json::to_string(&schema).unwrap();
        assert!(!text.contains("\"title\""), "{text}");
        assert!(!text.contains("\"default\":null"), "{text}");
        assert_eq!(
            schema["properties"]["note"]["type"],
            serde_json::json!(["string", "null"]),
            "{text}"
        );
        assert_eq!(
            schema["properties"]["items"]["type"],
            serde_json::json!(["array", "null"]),
            "{text}"
        );
        let validator = jsonschema::validator_for(&schema).unwrap();
        for ok in [
            serde_json::json!({}),
            serde_json::json!({"note": null, "mode": "pending", "items": ["a"]}),
        ] {
            assert!(validator.is_valid(&ok), "{ok} rejected by {text}");
        }
        for bad in [
            serde_json::json!({"note": 3}),
            serde_json::json!({"mode": "bogus"}),
            serde_json::json!({"items": "x"}),
        ] {
            assert!(!validator.is_valid(&bad), "{bad} accepted by {text}");
        }
    }

    /// schemars 0.8 emits draft-07 (`definitions` + `#/definitions/X`). Moonshot
    /// / Kimi validates tool schemas against draft 2020-12 and rejects the tool
    /// outright: "references must start with #/$defs/".
    #[test]
    fn nested_types_carry_no_draft_07_definitions() {
        let schema = schema_of::<Args>();
        let text = serde_json::to_string(&schema).unwrap();

        assert!(
            !text.contains("#/definitions/"),
            "draft-07 $ref path leaks to providers: {text}"
        );
        assert!(
            schema.get("definitions").is_none(),
            "draft-07 `definitions` key must be renamed: {text}"
        );
        assert!(
            schema.get("$defs").is_none(),
            "an expanded schema needs no definitions at all: {text}"
        );
    }

    /// A reference reaches a provider as the definition it names, at every
    /// depth. Moonshot refuses a reference followed from inside another
    /// reference — `update_plan`'s nested `PlanItem.status` is that shape — so
    /// no `$ref` may survive anywhere in the document.
    #[test]
    fn a_reference_is_expanded_wherever_it_appears() {
        let schema = schema_of::<PlanArgs>();
        let text = serde_json::to_string(&schema).unwrap();

        assert!(!text.contains("$ref"), "a reference leaked: {text}");
        let status =
            serde_json::to_string(&schema["properties"]["plan"]["items"]["properties"]["status"])
                .unwrap();
        assert!(status.contains(r#"["pending","in_progress"]"#), "{status}");
        assert!(status.contains("What the step is doing."), "{status}");
    }

    /// One definition used twice expands twice, with nothing left to share.
    #[test]
    fn a_definition_used_twice_is_expanded_twice() {
        let schema = schema_of::<PlanArgs>();

        assert_eq!(
            schema["properties"]["plan"]["items"]["properties"]["owner"]["properties"]["name"]["type"],
            "string"
        );
        assert_eq!(
            schema["properties"]["backup"]["properties"]["name"]["type"],
            "string"
        );
    }

    /// A recursive type has no finite expansion. `dereference` must leave its
    /// reference alone rather than hang, and must then keep the `$defs` entry
    /// that reference still names — removing it would leave a dangling `$ref`.
    #[test]
    fn a_recursive_type_keeps_its_reference_instead_of_hanging() {
        let schema = schema_of::<Node>();
        let text = serde_json::to_string(&schema).unwrap();

        assert!(text.contains("$ref"), "the cycle must survive: {text}");
        assert_eq!(schema["$defs"]["Node"]["type"], "object", "{text}");
    }
}
