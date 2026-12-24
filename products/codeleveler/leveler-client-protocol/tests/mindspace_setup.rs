use leveler_client_protocol::ClientCommand;

#[test]
fn mindspace_setup_uses_the_requesting_event_channel() {
    let command: ClientCommand = serde_json::from_value(serde_json::json!({
        "type": "configure_mind_space", "session_id": "mindspace:workspace",
        "query_id": "setup-1", "create": true, "name": "Notes",
        "vault_path": "/notes", "state_path": "/state"
    }))
    .expect("the local client can configure MindSpace");
    assert_eq!(
        command.session_id().unwrap().as_str(),
        "mindspace:workspace"
    );
}
