//! The schema a model receives is the contract the registry enforces.
//!
//! Every advertised tool must publish a closed object schema whose required
//! fields are declared, whose references resolve, and whose property shapes
//! are something a provider can compile. A tool that publishes one shape and
//! parses another is the class of defect this file exists to catch.

use leveler_tools::{CapabilityPacks, default_registry, model_surface};

fn configured_capabilities() -> leveler_tools::Capabilities {
    let search = leveler_tools::search::TavilySearchProvider::new(
        "tvly-test-value",
        None,
        10,
        std::time::Duration::from_secs(10),
    )
    .expect("a non-empty test key");
    leveler_tools::Capabilities::in_process(std::sync::Arc::new(
        leveler_core::environment().clone(),
    ))
    .with_search_provider(Some(std::sync::Arc::new(search)))
    .with_browser(std::sync::Arc::new(leveler_browser::Browser::new(
        leveler_core::environment().clone(),
        std::env::temp_dir().join("leveler-schema-contract-profile"),
        None,
    )))
    .with_computer_use(std::sync::Arc::new(leveler_cua::ComputerUse::new()))
    .with_native_actions(std::sync::Arc::new(leveler_native::NativeActions::new()))
}

fn surfaces() -> Vec<leveler_tools::ToolRegistry> {
    vec![
        default_registry(),
        model_surface(CapabilityPacks::ALL, &configured_capabilities()),
    ]
}

/// Every `$ref` points at a definition this schema itself contains. A dangling
/// reference is a provider-side rejection of the whole request, not one tool.
fn assert_refs_resolve(schema: &serde_json::Value, path: &str) {
    match schema {
        serde_json::Value::Object(map) => {
            if let Some(reference) = map.get("$ref").and_then(|value| value.as_str()) {
                let pointer = reference.strip_prefix('#').unwrap_or_else(|| {
                    panic!("{path}: only in-document refs are allowed, got {reference}")
                });
                assert!(
                    schema_pointer(schema, pointer).is_some(),
                    "{path}: dangling $ref {reference}"
                );
            }
            for (key, value) in map {
                assert_refs_resolve(value, &format!("{path}/{key}"));
            }
        }
        serde_json::Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                assert_refs_resolve(item, &format!("{path}/{index}"));
            }
        }
        _ => {}
    }
}

fn schema_pointer<'a>(root: &'a serde_json::Value, pointer: &str) -> Option<&'a serde_json::Value> {
    let mut current = root;
    for token in pointer.trim_start_matches('/').split('/') {
        if token.is_empty() {
            continue;
        }
        current = current.get(token)?;
    }
    Some(current)
}

/// A property must state a shape a provider can act on: a type, a reference,
/// an enum/const, or a combinator. An unconstrained property is not a contract.
fn assert_property_has_shape(property: &serde_json::Value, path: &str) {
    let has = |key: &str| property.get(key).is_some();
    assert!(
        has("type")
            || has("$ref")
            || has("enum")
            || has("const")
            || has("oneOf")
            || has("anyOf")
            || has("allOf"),
        "{path}: property has no declared shape: {property}"
    );
    if let Some(values) = property.get("enum").and_then(|value| value.as_array()) {
        assert!(!values.is_empty(), "{path}: empty enum");
    }
}

/// A nested object with declared properties is a struct-like input shape; it
/// must be closed too, or a provider accepts a field the parser drops.
fn assert_nested_objects_closed(value: &serde_json::Value, path: &str) {
    match value {
        serde_json::Value::Object(map) => {
            if map.contains_key("properties") {
                assert_eq!(
                    map.get("additionalProperties"),
                    Some(&serde_json::Value::Bool(false)),
                    "{path}: nested object with properties must be closed: {value}"
                );
            }
            for (key, child) in map {
                assert_nested_objects_closed(child, &format!("{path}/{key}"));
            }
        }
        serde_json::Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                assert_nested_objects_closed(item, &format!("{path}/{index}"));
            }
        }
        _ => {}
    }
}

#[test]
fn every_advertised_schema_is_closed_and_internally_consistent() {
    for registry in surfaces() {
        let definitions = registry.definitions();
        assert!(!definitions.is_empty());
        let mut seen = std::collections::BTreeSet::new();
        for definition in definitions {
            let name = &definition.name;
            assert!(seen.insert(name.clone()), "duplicate tool {name}");
            assert!(
                !definition.description.trim().is_empty(),
                "{name}: empty description"
            );
            let schema = &definition.input_schema;
            assert_eq!(
                schema.get("type").and_then(|value| value.as_str()),
                Some("object"),
                "{name}: a tool input schema must be an object: {schema}"
            );
            assert_eq!(
                schema.get("additionalProperties"),
                Some(&serde_json::Value::Bool(false)),
                "{name}: the published schema must reject undeclared fields: {schema}"
            );
            assert_nested_objects_closed(schema, name);
            let properties = schema
                .get("properties")
                .and_then(|value| value.as_object())
                .unwrap_or_else(|| panic!("{name}: properties must be an object: {schema}"));
            if let Some(required) = schema.get("required").and_then(|value| value.as_array()) {
                for field in required {
                    let field = field
                        .as_str()
                        .unwrap_or_else(|| panic!("{name}: non-string required entry {field}"));
                    assert!(
                        properties.contains_key(field),
                        "{name}: required `{field}` is not a declared property"
                    );
                }
            }
            for (property, value) in properties {
                assert_property_has_shape(value, &format!("{name}.{property}"));
            }
            assert_refs_resolve(schema, name);
            jsonschema::validator_for(schema)
                .unwrap_or_else(|error| panic!("{name}: schema does not compile: {error}"));
        }
    }
}

/// The runtime validates before dispatch, so an undeclared field on a valid
/// call is refused by the one schema the model was shown, not silently ignored
/// by the tool body.
#[tokio::test]
async fn an_undeclared_field_is_refused_before_the_tool_body_runs() {
    let dir = tempfile::tempdir().expect("workspace");
    std::fs::write(dir.path().join("a.txt"), "alpha\n").unwrap();
    let registry = default_registry();
    let workspace = leveler_execution::Workspace::new(dir.path()).expect("workspace");
    let context =
        leveler_tools::ToolContext::new(workspace, leveler_execution::PermissionProfile::Assisted);
    for (tool, input) in [
        (
            "read",
            serde_json::json!({"path": "a.txt", "__p1_undeclared": true}),
        ),
        (
            "write",
            serde_json::json!({
                "path": "b.txt",
                "content": "beta",
                "__p1_undeclared": true,
            }),
        ),
        (
            "edit",
            serde_json::json!({
                "path": "a.txt",
                "old_text": "alpha",
                "new_text": "gamma",
                "__p1_undeclared": true,
            }),
        ),
        (
            "command",
            serde_json::json!({"command": "true", "__p1_undeclared": true}),
        ),
    ] {
        let outcome = registry
            .execute(
                tool,
                input,
                context.clone(),
                tokio_util::sync::CancellationToken::new(),
            )
            .await;
        match outcome {
            Err(leveler_tools::ToolError::InvalidArguments { tool: named, .. }) => {
                assert_eq!(named, tool);
            }
            Err(other) => panic!("{tool}: wrong refusal {other}"),
            Ok(output) => panic!(
                "{tool}: an undeclared field was accepted: {}",
                output.content
            ),
        }
    }
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "alpha\n",
        "a refused call must not write"
    );
    assert!(!dir.path().join("b.txt").exists());
}

#[tokio::test]
async fn desktop_schema_and_direct_dispatch_reject_the_same_unsafe_requests() {
    use leveler_tools::{PermissionProfile, ToolContext};
    use serde_json::json;
    use tokio_util::sync::CancellationToken;
    let dir = tempfile::tempdir().unwrap();
    let context = ToolContext::new(
        leveler_execution::Workspace::new(dir.path()).unwrap(),
        PermissionProfile::Assisted,
    );
    let caps = configured_capabilities();
    for media in [false, true] {
        let registry = model_surface(
            CapabilityPacks {
                computer_use: true,
                media,
                ..CapabilityPacks::NONE
            },
            &caps,
        );
        for subset in [
            registry.read_only_subset(),
            registry.read_only_role_subset(),
        ] {
            assert!(subset.get("computer_act").is_none());
            assert!(subset.get("computer_record").is_none());
        }
        let mut cases = vec![
            (
                "computer_act",
                json!({"action":"set_value","reference":"never-issued"}),
                "value",
            ),
            (
                "computer_act",
                json!({"action":"key","window":1,"key":"a","text":"private-marker"}),
                "key",
            ),
            (
                "computer_observe",
                json!({"action":"tree","window":1,"depth":0}),
                "depth",
            ),
        ];
        if !media {
            let tool = registry.get("computer_observe").unwrap();
            assert!(!tool.input_schema().to_string().contains("screenshot"));
            assert!(!tool.description().contains("screenshot"));
            cases.push((
                "computer_observe",
                json!({"action":"screenshot","window":1}),
                "vision",
            ));
        }
        for (name, input, field) in cases {
            let tool = registry.get(name).unwrap();
            let schema = tool.input_schema();
            assert!(!jsonschema::validator_for(&schema).unwrap().is_valid(&input));
            let through_registry = registry
                .execute(
                    name,
                    input.clone(),
                    context.clone(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            let direct = tool
                .execute(input, context.clone(), CancellationToken::new())
                .await
                .unwrap();
            assert!(through_registry.metadata.is_null());
            if name == "computer_act" {
                assert_eq!(direct.metadata["computer_action"]["status"], "rejected");
            } else {
                assert!(direct.metadata.is_null());
            }
            for rejected in [through_registry, direct] {
                assert!(rejected.is_error);
                assert!(rejected.content.contains(field), "{}", rejected.content);
                assert!(!rejected.content.contains("private-marker"));
            }
        }
    }
}
