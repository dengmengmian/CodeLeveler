//! Wire-contract guards for Bot workspace decoupling (BWD-R1).

use leveler_client_protocol::bot::{
    BotConfig, BotCreate, BotDefaultWorkspaceChange, BotExecutionTarget, BotRequest,
    BotSessionPlacement, BotUpdate, WORKSPACE_CHANNEL,
};
use leveler_client_protocol::bot_automation::{BotAutomationCreate, BotAutomationTrigger};
use leveler_client_protocol::{PermissionProfile, ProtocolCapability, current_capabilities};

#[test]
fn bot_config_has_one_authoritative_default_workspace_field() {
    let config = BotConfig {
        model: None,
        thinking: None,
        default_workspace: None,
        permission_mode: PermissionProfile::RequestApproval,
    };
    let wire = serde_json::to_value(&config).unwrap();
    assert!(wire.get("default_workspace").is_none());
    assert!(wire.get("workspace").is_none());

    let legacy: BotConfig = serde_json::from_value(serde_json::json!({
        "workspace": "/tmp/project",
        "permission_mode": "request_approval"
    }))
    .unwrap();
    assert_eq!(legacy.default_workspace.as_deref(), Some("/tmp/project"));
}

#[test]
fn retired_capability_allowlists_are_rejected_not_ignored() {
    // An older client must fail loudly instead of silently creating a Bot
    // with wider authority under the shared Agent capability model.
    for legacy in [
        serde_json::json!({"name": "Old", "allowed_tools": ["read"]}),
        serde_json::json!({"name": "Old", "allowed_skills": ["review"]}),
        serde_json::json!({"name": "Old", "allowed_mcp": ["srv"]}),
        serde_json::json!({"name": "Old", "knowledge_read": ["Inbox/"]}),
        serde_json::json!({"name": "Old", "knowledge_write": ["Inbox/"]}),
    ] {
        let parsed = serde_json::from_value::<BotCreate>(legacy.clone());
        assert!(
            parsed.is_err(),
            "BotCreate accepted retired field: {legacy}"
        );
    }
    let config = serde_json::from_value::<BotConfig>(serde_json::json!({
        "permission_mode": "request_approval",
        "allowed_tools": ["read"]
    }));
    assert!(config.is_err(), "BotConfig accepted retired field");
    let update = serde_json::from_value::<BotUpdate>(serde_json::json!({
        "name": "Old",
        "description": "",
        "config": {"permission_mode": "request_approval", "allowed_mcp": ["srv"]}
    }));
    assert!(update.is_err(), "BotUpdate accepted retired field");
}

#[test]
fn bot_thinking_is_optional_and_distinguishes_inherit_auto_and_off() {
    use leveler_client_protocol::ThinkingLevel;

    // Historical configs without the field keep inheritance, never `Auto`.
    let legacy = serde_json::from_value::<BotConfig>(serde_json::json!({
        "permission_mode": "request_approval"
    }))
    .unwrap();
    assert_eq!(legacy.thinking, None);

    let create = serde_json::from_value::<BotCreate>(serde_json::json!({
        "name": "Helper"
    }))
    .unwrap();
    assert_eq!(create.thinking, None);

    for level in [
        ThinkingLevel::Auto,
        ThinkingLevel::Off,
        ThinkingLevel::Low,
        ThinkingLevel::Max,
    ] {
        let create: BotCreate = serde_json::from_value(serde_json::json!({
            "name": "Helper",
            "thinking": level.as_str()
        }))
        .unwrap();
        assert_eq!(create.thinking, Some(level));
        let config = BotConfig {
            model: None,
            thinking: Some(level),
            default_workspace: None,
            permission_mode: PermissionProfile::RequestApproval,
        };
        let wire = serde_json::to_value(&config).unwrap();
        assert_eq!(wire["thinking"], serde_json::json!(level.as_str()));
        let roundtrip: BotConfig = serde_json::from_value(wire).unwrap();
        assert_eq!(roundtrip.thinking, Some(level));
    }

    // Inheritance omits the field; an explicit Auto is a real choice.
    let inherit = serde_json::to_value(BotConfig {
        model: None,
        thinking: None,
        default_workspace: None,
        permission_mode: PermissionProfile::RequestApproval,
    })
    .unwrap();
    assert!(inherit.get("thinking").is_none());
    let auto = serde_json::to_value(BotConfig {
        model: None,
        thinking: Some(ThinkingLevel::Auto),
        default_workspace: None,
        permission_mode: PermissionProfile::RequestApproval,
    })
    .unwrap();
    assert_eq!(auto["thinking"], serde_json::json!("auto"));
    let off = serde_json::to_value(BotConfig {
        model: None,
        thinking: Some(ThinkingLevel::Off),
        default_workspace: None,
        permission_mode: PermissionProfile::RequestApproval,
    })
    .unwrap();
    assert_eq!(off["thinking"], serde_json::json!("off"));
    assert_ne!(inherit.get("thinking"), auto.get("thinking"));
    assert_ne!(auto["thinking"], off["thinking"]);
}

#[test]
fn bot_config_wire_shape_carries_only_model_default_and_permission() {
    let config = BotConfig {
        model: None,
        thinking: None,
        default_workspace: Some("/tmp/project".into()),
        permission_mode: PermissionProfile::FullAccess,
    };
    let wire = serde_json::to_value(&config).unwrap();
    let object = wire.as_object().unwrap();
    assert_eq!(
        object
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        ["default_workspace", "model", "permission_mode"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    );
}

#[test]
fn create_without_project_is_valid_and_does_not_invent_a_workspace() {
    let create: BotCreate = serde_json::from_value(serde_json::json!({"name": "Helper"})).unwrap();
    assert_eq!(create.default_workspace, None);
}

#[test]
fn update_distinguishes_keep_set_and_clear() {
    let base = serde_json::json!({
        "name": "Helper",
        "description": "",
        "config": { "permission_mode": "request_approval" }
    });
    let keep: BotUpdate = serde_json::from_value(base.clone()).unwrap();
    assert_eq!(
        keep.default_workspace_change,
        BotDefaultWorkspaceChange::Keep
    );

    let mut clear = base.clone();
    clear["default_workspace_change"] = serde_json::json!({"kind": "clear"});
    let clear: BotUpdate = serde_json::from_value(clear).unwrap();
    assert_eq!(
        clear.default_workspace_change,
        BotDefaultWorkspaceChange::Clear
    );

    let mut set = base;
    set["default_workspace_change"] = serde_json::json!({"kind": "set", "path": "/tmp/project"});
    let set: BotUpdate = serde_json::from_value(set).unwrap();
    assert_eq!(
        set.default_workspace_change,
        BotDefaultWorkspaceChange::Set {
            path: "/tmp/project".into()
        }
    );
    assert_ne!(
        keep.default_workspace_change,
        clear.default_workspace_change
    );
}

#[test]
fn bot_update_distinguishes_keep_set_and_clear_thinking() {
    use leveler_client_protocol::ThinkingLevel;

    let base = serde_json::json!({
        "name": "Helper",
        "description": "",
        "config": { "permission_mode": "request_approval" }
    });
    // Omitting clear_thinking is the legacy shape: false keeps an existing override.
    let keep: BotUpdate = serde_json::from_value(base.clone()).unwrap();
    assert!(!keep.clear_thinking);
    assert_eq!(keep.config.thinking, None);
    let keep_wire = serde_json::to_value(&keep).unwrap();
    assert!(
        keep_wire.get("clear_thinking").is_none(),
        "false must not be emitted: {keep_wire}"
    );
    assert!(keep_wire["config"].get("thinking").is_none());

    // Setting a value keeps Auto and Off distinct from inheritance.
    for level in [ThinkingLevel::Auto, ThinkingLevel::Off] {
        let mut set = base.clone();
        set["config"]["thinking"] = serde_json::json!(level.as_str());
        let set: BotUpdate = serde_json::from_value(set).unwrap();
        assert_eq!(set.config.thinking, Some(level));
        assert!(!set.clear_thinking);
        assert!(
            serde_json::to_value(&set)
                .unwrap()
                .get("clear_thinking")
                .is_none(),
            "explicit set never emits clear_thinking"
        );
    }

    // No thinking value plus clear_thinking=true restores inheritance.
    let mut clear = base;
    clear["clear_thinking"] = serde_json::json!(true);
    let clear: BotUpdate = serde_json::from_value(clear).unwrap();
    assert_eq!(clear.config.thinking, None);
    assert!(clear.clear_thinking);
    let clear_wire = serde_json::to_value(&clear).unwrap();
    assert_eq!(clear_wire["clear_thinking"], serde_json::json!(true));
    assert!(clear_wire["config"].get("thinking").is_none());
}

#[test]
fn placement_and_target_roundtrip_without_string_sentinels() {
    for placement in [
        BotSessionPlacement::Default,
        BotSessionPlacement::Project {
            path: "/tmp/p".into(),
        },
        BotSessionPlacement::Projectless,
        BotSessionPlacement::SessionWorkspace {
            base: "/tmp/base".into(),
        },
    ] {
        let json = serde_json::to_value(&placement).unwrap();
        let back: BotSessionPlacement = serde_json::from_value(json).unwrap();
        assert_eq!(back, placement);
    }

    let open: BotRequest = serde_json::from_value(serde_json::json!({
        "type": "open_chat",
        "bot_ref": "bot_1",
        "placement": {"kind": "projectless"}
    }))
    .unwrap();
    let BotRequest::OpenChat {
        bot_ref, placement, ..
    } = open
    else {
        panic!("expected OpenChat");
    };
    assert_eq!(bot_ref, "bot_1");
    assert_eq!(placement, BotSessionPlacement::Projectless);

    // Omitted placement resolves to Default, never to a guessed project.
    let open: BotRequest = serde_json::from_value(serde_json::json!({
        "type": "open_chat",
        "bot_ref": "bot_1"
    }))
    .unwrap();
    assert!(matches!(
        open,
        BotRequest::OpenChat {
            placement: BotSessionPlacement::Default,
            ..
        }
    ));

    assert_eq!(
        BotExecutionTarget::Project {
            path: "/tmp/p".into()
        }
        .workspace_key(),
        Some("/tmp/p")
    );
    assert_eq!(BotExecutionTarget::Projectless.workspace_key(), None);
}

#[test]
fn automation_creation_requires_an_explicit_target() {
    let missing = serde_json::from_value::<BotAutomationCreate>(serde_json::json!({
        "name": "daily",
        "trigger": {"kind": "event", "rule": {"kinds": ["task_state_changed"]}},
        "prompt": "summarize"
    }));
    assert!(missing.is_err(), "missing target must be rejected");

    let explicit = serde_json::from_value::<BotAutomationCreate>(serde_json::json!({
        "name": "daily",
        "target": {"kind": "projectless"},
        "trigger": {"kind": "event", "rule": {"kinds": ["task_state_changed"]}},
        "prompt": "summarize"
    }))
    .unwrap();
    assert_eq!(explicit.target, BotExecutionTarget::Projectless);
    assert!(
        serde_json::to_value(BotAutomationTrigger::Event {
            rule: Default::default()
        })
        .is_ok()
    );
}

#[test]
fn protocol_announces_the_decoupling_and_parity_capabilities() {
    assert!(current_capabilities().contains(&ProtocolCapability::BotWorkspaceDecoupling));
    assert!(current_capabilities().contains(&ProtocolCapability::BotCapabilityParity));
    let envelope = leveler_client_protocol::ProtocolEnvelope::wrap(BotRequest::List);
    assert!(
        envelope
            .capabilities
            .contains(&ProtocolCapability::BotWorkspaceDecoupling)
    );
    assert!(
        envelope
            .capabilities
            .contains(&ProtocolCapability::BotCapabilityParity)
    );
    assert_eq!(WORKSPACE_CHANNEL, "bot:workspace");
}
