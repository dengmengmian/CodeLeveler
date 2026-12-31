//! Group membership and private Home isolation over the local wire.
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::bot::{BotRequest, BotResponse, WORKSPACE_CHANNEL};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, RuntimeEvent, SessionId,
};
use leveler_model::ModelRef;
use leveler_project::Layout;

fn write_config(home: &std::path::Path) {
    std::fs::write(
        home.join("config.toml"),
        r#"
default_model = "deepseek/m"

[providers.deepseek]
base_url = "http://127.0.0.1:9/v1"
api_key_env = "DEEPSEEK_API_KEY"

[models."m"]
provider = "deepseek"
"#,
    )
    .unwrap();
}

async fn ask_bots(client: &Arc<InProcessRuntimeClient>, request: BotRequest) -> BotResponse {
    let requester = SessionId::new(WORKSPACE_CHANNEL);
    let mut events = client.subscribe_session(&requester);
    let query_id = CommandId::generate();
    client
        .send(ClientCommand::ManageBots {
            requester_session_id: requester.clone(),
            query_id: query_id.clone(),
            request: Box::new(request),
        })
        .await
        .expect("send ManageBots");
    loop {
        match tokio::time::timeout(Duration::from_secs(20), events.recv()).await {
            Ok(Ok(RuntimeEvent::BotManaged {
                query_id: answered,
                response,
                ..
            })) if answered == query_id => return *response,
            Ok(Ok(_)) | Ok(Err(_)) => continue,
            Err(error) => panic!("no Bot answer: {error}"),
        }
    }
}

async fn query(client: &Arc<InProcessRuntimeClient>, value: Value) -> Value {
    let request = serde_json::from_value(value).expect("supported Bot group command");
    serde_json::to_value(ask_bots(client, request).await).unwrap()
}
#[tokio::test]
async fn group_replay_and_home_isolation() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let other_workspace = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "test-bot-foundation-key");
    }
    write_config(home.path());
    let state_dir = home.path().join("state-a");
    let layout = Layout::from_parts(
        workspace.path().to_path_buf(),
        workspace.path().join("configs"),
        state_dir,
    );
    let app = Arc::new(Application::assemble(layout.clone()).unwrap());
    let model = ModelRef::parse("deepseek/m").unwrap();
    let client = Arc::new(InProcessRuntimeClient::new_with_options(
        app.clone(),
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
        // Even an auto-approving daemon must not auto-approve Bot sessions.
        true,
    ));

    let mut ids = Vec::new();
    for name in ["Alpha", "Beta", "Gamma"] {
        let response = query(&client, json!({"type":"create","create":{"name":name}})).await;
        assert_eq!(response["type"], "bot", "{response}");
        ids.push(response["bot"]["id"].clone());
    }
    let create = json!({"type":"group_create","name":"Team","members":&ids[..2],"request_id":CommandId::generate()});
    let result = query(&client, create.clone()).await;
    assert_eq!(result["type"], "group", "{result}");
    assert_eq!(result["group"]["budget"], Value::Null);
    assert_eq!(query(&client, create.clone()).await, result);
    let mut conflict = create.clone();
    conflict["name"] = json!("Other");
    assert_eq!(query(&client, conflict).await["code"], "conflict");
    let group = &result["group"]["id"];
    let placement = json!({"kind":"project","path":workspace.path()});
    let open = |member: &Value| json!({"type":"group_open","group_id":group,"member":member,"placement":placement});
    assert_eq!(query(&client, open(&ids[2])).await["type"], "error");
    let first = query(&client, open(&ids[0])).await;
    assert_eq!(first["type"], "group", "{first}");
    assert_eq!(query(&client, open(&ids[0])).await, first);
    let session = &first["group"]["sessions"][ids[0].as_str().unwrap()];
    assert!(session.is_string(), "{first}");
    let home_chat = query(
        &client,
        json!({"type":"open_chat","bot_ref":ids[0],"placement":placement}),
    )
    .await;
    assert_eq!(home_chat["type"], "chat", "{home_chat}");
    assert_ne!(&home_chat["session_id"], session);
    // One capture authority per shared group conversation: the member session
    // is stored with memory capture off, while the Bot's own main chat keeps
    // the generic capture default. Workers/automation are pinned by the
    // bot_host role-policy unit test.
    let db = app.open_database().await.unwrap();
    let sessions = leveler_storage::SessionRepository::new(&db);
    let group_behavior = sessions
        .automatic_behavior(&SessionId::new(session.as_str().unwrap()))
        .await
        .unwrap();
    assert!(
        group_behavior.assists && !group_behavior.memory_capture,
        "{group_behavior:?}"
    );
    let home_behavior = sessions
        .automatic_behavior(&SessionId::new(home_chat["session_id"].as_str().unwrap()))
        .await
        .unwrap();
    assert!(home_behavior.memory_capture, "{home_behavior:?}");
    let second=query(&client,json!({"type":"group_create","name":"Another","members":&ids[..2],"request_id":CommandId::generate()})).await;
    let second = query(
        &client,
        json!({"type":"group_open","group_id":second["group"]["id"],"member":ids[0],"placement":placement}),
    )
    .await;
    assert_eq!(second["type"], "group");
    let second_session = &second["group"]["sessions"][ids[0].as_str().unwrap()];
    assert_ne!(session, second_session);
    assert_ne!(&home_chat["session_id"], second_session);
    let other = Arc::new(InProcessRuntimeClient::new_with_options(
        Arc::new(Application::assemble(layout).unwrap()),
        model,
        leveler_execution::PermissionProfile::Assisted,
        false,
        true,
    ));
    assert_eq!(query(&other, open(&ids[0])).await, first);
    assert_eq!(
        query(&other, json!({"type":"group_list"})).await["groups"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        query(&client, json!({"type":"pause","bot_ref":ids[1]})).await["type"],
        "bot"
    );
    assert_eq!(query(&client, open(&ids[1])).await["code"], "blocked");
    let mut duplicate = create;
    duplicate["request_id"] = json!(CommandId::generate());
    duplicate["members"] = json!([ids[0], ids[0]]);
    assert_eq!(query(&client, duplicate).await["code"], "invalid");
    let update = json!({"type":"group_update","group_id":group,"expected_version":1,"name":"Team 2","members":[ids[0],ids[2]],"mode":"leader","leader":ids[0],"roles":{(ids[2].as_str().unwrap()):"QA"}});
    let mut invalid = update.clone();
    invalid["budget"] = json!({"max_model_requests": 0});
    assert_eq!(query(&client, invalid).await["code"], "invalid");
    let mut update = update;
    update["budget"] = json!({"max_model_requests": 7});
    let revised = query(&client, update.clone()).await;
    assert_eq!(revised["group"]["budget"]["max_model_requests"], 7);
    assert_eq!(revised["group"]["budget"]["max_duration_secs"], Value::Null);
    assert_eq!(revised["group"]["budget"]["max_model_tokens"], Value::Null);
    assert_eq!(revised["group"]["version"], 2, "{revised}");
    assert_eq!(query(&other, update).await["code"], "conflict");
    assert_eq!(query(&client, open(&ids[1])).await["code"], "not_found");
    assert_eq!(
        query(&client, open(&ids[0])).await["group"]["sessions"][ids[0].as_str().unwrap()],
        *session
    );
    let closed = query(
        &client,
        json!({"type":"group_dissolve","group_id":group,"expected_version":2}),
    )
    .await;
    assert_eq!(closed["group"]["dissolved"], true);
    assert_eq!(query(&client, open(&ids[0])).await["code"], "not_found");
    assert_eq!(
        query(
            &client,
            json!({"type":"open_chat","bot_ref":ids[0],"placement":placement})
        )
        .await["session_id"],
        home_chat["session_id"]
    );
    let foreign = Layout::from_parts(
        other_workspace.path().to_owned(),
        home.path().join("configs"),
        home.path().join("other-state"),
    );
    let foreign = Arc::new(InProcessRuntimeClient::new_with_options(
        Arc::new(Application::assemble(foreign).unwrap()),
        ModelRef::parse("deepseek/m").unwrap(),
        leveler_execution::PermissionProfile::Assisted,
        false,
        true,
    ));
    let foreign_groups = query(&foreign, json!({"type":"group_list"})).await;
    assert_eq!(foreign_groups["groups"].as_array().unwrap().len(), 1);
    let foreign_get = query(
        &foreign,
        json!({"type":"group_get","group_id":second["group"]["id"]}),
    )
    .await;
    assert_eq!(foreign_get["type"], "group");
    assert_eq!(foreign_get["group"]["id"], second["group"]["id"]);
    // A global Group can be opened on each project Host; the Host whose
    // workspace is not the requested placement refuses to guess.
    assert_eq!(
        query(&foreign, json!({"type":"group_open","group_id":second["group"]["id"],"member":ids[0],"placement":placement})).await["code"],
        "wrong_workspace"
    );
}
