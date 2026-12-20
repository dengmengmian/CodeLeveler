#![cfg(unix)]

use async_trait::async_trait;
use leveler_agent_core::{Agent, LoopStop};
use leveler_core::{CommandId, RequestId, SessionId, ToolCallId};
use leveler_engine_core::{
    ActiveTurn, EngineError, RuntimeBuilder, RuntimeDomain, TaskOutcome, TurnInteraction,
    envelope::{EventEnvelope, EventPayload, MechanicalEvent},
    host::{
        CommandRequest, Host, HostClient, HostCommand, HostEndpoint, HostError, HostInteractions,
        PendingInteraction, RuntimeHost,
    },
    tool_host::{
        Access, AdmittedCall, Approval, OperationOutcome, OperationScope, OperationState, Proposal,
        ResourceAction, SecureToolHost, ToolAuthority, ToolExecution, ToolMode,
    },
};
use leveler_lifecycle::SessionStatus;
use leveler_model::{
    ContentPart, FinishReason, Message, ModelError, ModelEventStream, ModelProfile, ModelRef,
    ModelRequest, ModelResponse, ModelRuntime, Role, TokenUsage, ToolCall, ToolDefinition,
    stream_from_response,
};
use serde_json::json;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

const LIMIT: Duration = Duration::from_secs(12);

struct FixtureModel;

#[async_trait]
impl ModelRuntime for FixtureModel {
    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<ModelEventStream, ModelError> {
        Ok(stream_from_response(self.generate(request, cancel).await?))
    }

    async fn generate(
        &self,
        request: ModelRequest,
        _: CancellationToken,
    ) -> Result<ModelResponse, ModelError> {
        let last_result = request
            .messages
            .iter()
            .any(|message| message.role == Role::Tool);
        let hold = request
            .messages
            .iter()
            .any(|message| message.text_content() == "hold");
        let (message, finish_reason) = if last_result {
            (
                Message::text(Role::Assistant, "fixture settled"),
                FinishReason::Stop,
            )
        } else {
            (
                Message::from_parts(
                    Role::Assistant,
                    vec![ContentPart::ToolCall {
                        call: ToolCall {
                            id: ToolCallId::new("record-call"),
                            name: "record_fixture".into(),
                            arguments: json!({"hold":hold}),
                        },
                    }],
                    None,
                ),
                FinishReason::ToolCalls,
            )
        };
        Ok(ModelResponse {
            request_id: RequestId::generate(),
            message,
            finish_reason,
            usage: TokenUsage::default(),
        })
    }

    async fn profile(&self, _: &ModelRef) -> Result<ModelProfile, ModelError> {
        Err(ModelError::new(
            leveler_model::ModelErrorKind::Other,
            "unused fixture profile",
        ))
    }
}

struct FixtureDomain {
    interactions: HostInteractions,
    receipts: PathBuf,
    requires_label: bool,
    completing: Option<Arc<tokio::sync::Barrier>>,
}

#[async_trait]
impl ToolAuthority for FixtureDomain {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![ToolDefinition {
            name: "record_fixture".into(),
            description: "Record a fixture receipt".into(),
            input_schema: json!({"type":"object","additionalProperties":false,"required":["hold"],"properties":{"hold":{"type":"boolean"}}}),
        }]
    }

    async fn resolve(&self, _: &ToolCall) -> Result<ResourceAction, String> {
        Ok(ResourceAction {
            version: 1,
            authority: "fixture".into(),
            resource: "receipt".into(),
            action: "record_fixture".into(),
            generation: 1,
            access: Access::Write,
        })
    }

    async fn invoke(&self, call: AdmittedCall<'_>, cancel: CancellationToken) -> ToolExecution {
        let hold = call.call().arguments["hold"].as_bool().unwrap();
        let result = if hold {
            "hold".to_string()
        } else if self.requires_label {
            match self
                .interactions
                .clarify(
                    call.session_id(),
                    call.turn_id(),
                    "Choose an isolated receipt label".into(),
                    vec!["blue".into(), "green".into()],
                    cancel,
                )
                .await
            {
                Ok(result) => result,
                Err(_) => {
                    return ToolExecution::NoEffect {
                        content: "no label recorded".into(),
                    };
                }
            }
        } else {
            "confirmed".to_string()
        };
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.receipts)
            .unwrap();
        writeln!(file, "{result}").unwrap();
        file.sync_all().unwrap();
        if hold {
            std::future::pending::<()>().await;
        }
        ToolExecution::Applied {
            content: result,
            evidence: "fixture.receipt".into(),
        }
    }
}

#[async_trait]
impl RuntimeDomain for FixtureDomain {
    async fn context(
        &self,
        _: &ActiveTurn<'_>,
        history: Vec<Message>,
    ) -> Result<Vec<Message>, EngineError> {
        Ok(history)
    }
    async fn complete(&self, _: &ActiveTurn<'_>, _: &LoopStop) -> Result<TaskOutcome, EngineError> {
        if let Some(barrier) = &self.completing {
            barrier.wait().await;
            barrier.wait().await;
        }
        Ok(TaskOutcome::Completed)
    }
}

#[tokio::test]
#[ignore = "launched by the local IPC process tests"]
async fn runtime_host_child() {
    let root = PathBuf::from(std::env::var_os("LEVELER_IPC_FIXTURE_ROOT").unwrap());
    let product = std::env::var("LEVELER_IPC_FIXTURE_PRODUCT").unwrap();
    let data = root.join(&product);
    let runtime = RuntimeBuilder::new(&data)
        .build(
            Agent::new(Arc::new(FixtureModel), ModelRef::new("fixture", "fixture")),
            ToolMode::Assisted,
        )
        .await
        .unwrap();
    let interactions = HostInteractions::default();
    let receipts = data.join("fixture-receipts");
    let seed_effect = std::env::var_os("LEVELER_IPC_FIXTURE_UNPROJECTED").is_some();
    let domain = FixtureDomain {
        interactions: interactions.clone(),
        receipts,
        requires_label: !seed_effect,
        completing: None,
    };
    if seed_effect {
        seed_unprojected_effect(&runtime.engine, &domain, &data).await;
        return;
    }
    let adapter = RuntimeHost::new(Arc::new(runtime), Arc::new(domain), interactions);
    let endpoint = HostEndpoint::new(root.join("ipc"), product).unwrap();
    let stop = CancellationToken::new();
    let observer = stop.clone();
    tokio::spawn(async move {
        let marker = data.join("stop");
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        observer.cancel();
    });
    Host::bind(endpoint, Arc::new(adapter))
        .unwrap()
        .serve(stop)
        .await
        .unwrap();
}

async fn seed_unprojected_effect(
    engine: &leveler_engine_core::PersistentEngine,
    domain: &FixtureDomain,
    data: &Path,
) {
    struct ApproveFixture;
    #[async_trait]
    impl TurnInteraction for ApproveFixture {
        type Request = Proposal;
        type Answer = Approval;

        async fn ask(&self, _: &leveler_core::TurnId, proposal: &Proposal) -> Approval {
            proposal.answer(true)
        }
    }

    let session = engine.create().await.unwrap();
    let turn = engine
        .start(&session, Message::user_input("seed confirmed effect"))
        .await
        .unwrap();
    let host = SecureToolHost::new(&turn, domain, &ApproveFixture, ToolMode::Assisted);
    // Persist the authority outcome without appending the model-facing transcript.
    let result = host
        .dispatch(
            "confirmed-command",
            ToolCall {
                id: ToolCallId::new("confirmed-call"),
                name: "record_fixture".into(),
                arguments: json!({"hold": false}),
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!result.is_error);
    let operation = engine
        .operation(
            &session,
            &OperationScope::operation_id(&session, "confirmed-command"),
        )
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(operation.state, OperationState::Settled(result) if result.outcome == OperationOutcome::Applied)
    );
    let pending = data.join("confirmed-pending");
    fs::write(&pending, session.as_str()).unwrap();
    fs::rename(pending, data.join("confirmed-session")).unwrap();
    std::future::pending::<()>().await;
}

struct Process(Child);

impl Process {
    fn start(root: &Path, product: &str) -> Self {
        Self(Self::command(root, product).spawn().unwrap())
    }

    fn command(root: &Path, product: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "runtime_host_child", "--ignored", "--nocapture"])
            .env_clear()
            .env("LEVELER_IPC_FIXTURE_ROOT", root)
            .env("LEVELER_IPC_FIXTURE_PRODUCT", product)
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        command
    }

    fn kill(&mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }

    async fn stop(&mut self, dir: &Path) {
        fs::write(dir.join("stop"), "stop").unwrap();
        let result = until(|| std::future::ready(self.0.try_wait().unwrap())).await;
        assert!(result.success());
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

async fn until<T>(mut condition: impl AsyncFnMut() -> Option<T>) -> T {
    tokio::time::timeout(LIMIT, async {
        loop {
            if let Some(result) = condition().await {
                return result;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("local host fixture deadline")
}

async fn client(root: &Path, product: &str) -> HostClient {
    let endpoint = HostEndpoint::new(root.join("ipc"), product.to_string()).unwrap();
    until(|| async { HostClient::connect(endpoint.clone()).await.ok() }).await
}

fn request(id: &str, command: HostCommand, generation: Option<u64>) -> CommandRequest {
    CommandRequest {
        command_id: CommandId::new(id),
        expected_generation: generation,
        command,
    }
}

async fn event_after(
    host: &HostClient,
    session: &SessionId,
    after: i64,
    name: &str,
) -> EventEnvelope {
    let mut events = host.subscribe(session, after);
    tokio::time::timeout(LIMIT, async {
        loop {
            let event = events.next().await.unwrap();
            if matches!(&event.payload, EventPayload::Domain(domain) if domain.namespace == "runtime.host" && domain.name == name) {
                return event;
            }
        }
    }).await.expect("interaction was published")
}

#[tokio::test]
async fn process_host_keeps_scoped_approvals_and_clarification_through_client_reconnect() {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let root = tmp.path();
    let mut alpha = Process::start(root, "alpha");
    let mut beta = Process::start(root, "beta");
    let host = client(root, "alpha").await;
    let other = client(root, "beta").await;
    let endpoint = root.join("ipc/alpha");
    for (path, mode) in [
        (endpoint.clone(), 0o700),
        (endpoint.join("host.sock"), 0o600),
        (endpoint.join("host.auth"), 0o600),
    ] {
        assert_eq!(
            fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777,
            mode
        );
    }
    let create = request("create", HostCommand::Create, None);
    let session = host.command(create.clone()).await.unwrap().session_id;
    assert_ne!(other.command(create).await.unwrap().session_id, session);
    assert!(matches!(
        other.snapshot(&session).await,
        Err(HostError::NotFound)
    ));
    let start = request(
        "start",
        HostCommand::Send {
            session: session.clone(),
            text: "open".into(),
        },
        Some(0),
    );
    let receipt = host.command(start.clone()).await.unwrap();
    assert_eq!(host.command(start).await.unwrap(), receipt);
    assert_eq!(
        host.command(request(
            "start",
            HostCommand::Send {
                session: session.clone(),
                text: "different input".into(),
            },
            Some(0)
        ))
        .await,
        Err(HostError::CommandConflict)
    );
    let approval = event_after(&host, &session, 0, "approval_required").await;
    let snapshot = host.snapshot(&session).await.unwrap();
    let PendingInteraction::Approval { id, .. } = &snapshot.pending[0] else {
        panic!("expected live approval")
    };
    let answer = HostCommand::ApprovalAnswer {
        session: session.clone(),
        interaction_id: id.clone(),
        allow: true,
    };
    assert_eq!(
        host.command(request("stale", answer.clone(), Some(0)))
            .await,
        Err(HostError::StaleGeneration)
    );
    assert_eq!(
        other
            .command(request("foreign", answer.clone(), Some(receipt.generation)))
            .await,
        Err(HostError::NotFound)
    );
    drop(host);

    let host = client(root, "alpha").await;
    let answer = request("allow", answer, Some(receipt.generation));
    let accepted = host.command(answer.clone()).await.unwrap();
    assert_eq!(host.command(answer).await.unwrap(), accepted);
    let clarification =
        event_after(&host, &session, approval.sequence, "clarification_required").await;
    let pending = host.snapshot(&session).await.unwrap().pending;
    let PendingInteraction::Clarification { id, .. } = &pending[0] else {
        panic!("expected live clarification")
    };
    let reply = HostCommand::ClarificationAnswer {
        session: session.clone(),
        interaction_id: id.clone(),
        answer: "blue".into(),
    };
    host.command(request("choose", reply.clone(), Some(receipt.generation)))
        .await
        .unwrap();
    let finished = until(|| async {
        host.events(&session, clarification.sequence, 32)
            .await
            .unwrap()
            .into_iter()
            .find(|event| {
                matches!(
                    event.payload,
                    EventPayload::Mechanical(MechanicalEvent::TaskFinished { .. })
                )
            })
    })
    .await;
    assert!(finished.sequence > clarification.sequence);
    assert_eq!(
        fs::read_to_string(root.join("alpha/fixture-receipts")).unwrap(),
        "blue\n"
    );
    assert_eq!(
        host.command(request("late", reply, Some(receipt.generation)))
            .await,
        Err(HostError::NotActive)
    );
    let snapshot = host.snapshot(&session).await.unwrap();
    assert_eq!(snapshot.status, SessionStatus::Completed);
    assert!(!snapshot.has_unprojected_effects);
    alpha.stop(&root.join("alpha")).await;
    beta.stop(&root.join("beta")).await;
}

#[tokio::test]
async fn process_restart_retains_command_receipts_and_blocks_unknown_effects() {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let root = tmp.path();
    let mut process = Process::start(root, "sales");
    let host = client(root, "sales").await;
    let create = request("create", HostCommand::Create, None);
    let session = host.command(create.clone()).await.unwrap().session_id;
    let start = request(
        "start",
        HostCommand::Send {
            session: session.clone(),
            text: "hold".into(),
        },
        Some(0),
    );
    let admitted = host.command(start.clone()).await.unwrap();
    let approval = event_after(&host, &session, 0, "approval_required").await;
    let pending = host.snapshot(&session).await.unwrap().pending;
    let answer = request(
        "allow",
        HostCommand::ApprovalAnswer {
            session: session.clone(),
            interaction_id: pending[0].id().to_string(),
            allow: true,
        },
        Some(admitted.generation),
    );
    let accepted = host.command(answer.clone()).await.unwrap();
    let path = root.join("sales/fixture-receipts");
    until(|| async { (fs::read_to_string(&path).ok().as_deref() == Some("hold\n")).then_some(()) })
        .await;
    process.kill();

    let mut restarted = Process::start(root, "sales");
    let host = client(root, "sales").await;
    assert_eq!(host.command(create).await.unwrap().session_id, session);
    assert_eq!(host.command(start).await.unwrap(), admitted);
    assert_eq!(host.command(answer).await.unwrap(), accepted);
    let snapshot = host.snapshot(&session).await.unwrap();
    assert_eq!(snapshot.status, SessionStatus::Interrupted);
    assert!(snapshot.pending.is_empty());
    assert!(snapshot.outcome_unknown);
    assert!(!snapshot.has_unprojected_effects);
    let mut events = host.subscribe(&session, approval.sequence);
    let event = tokio::time::timeout(LIMIT, events.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(event.sequence, approval.sequence + 1);
    assert_eq!(
        host.command(request(
            "resume-now",
            HostCommand::Resume {
                session: session.clone()
            },
            Some(snapshot.generation)
        ))
        .await,
        Err(HostError::OutcomeUnknown)
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "hold\n");
    restarted.stop(&root.join("sales")).await;
}

#[tokio::test]
async fn process_restart_reports_known_effect_without_transcript_and_blocks_next_turn() {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let root = tmp.path();
    let data = root.join("sales");
    let mut process = Process(
        Process::command(root, "sales")
            .env("LEVELER_IPC_FIXTURE_UNPROJECTED", "1")
            .spawn()
            .unwrap(),
    );
    let session = until(|| async {
        fs::read_to_string(data.join("confirmed-session"))
            .ok()
            .map(SessionId::new)
    })
    .await;
    process.kill();

    let mut restarted = Process::start(root, "sales");
    let host = client(root, "sales").await;
    let snapshot = host.snapshot(&session).await.unwrap();
    assert_eq!(snapshot.status, SessionStatus::Interrupted);
    assert!(!snapshot.outcome_unknown);
    assert!(snapshot.has_unprojected_effects);
    assert!(
        snapshot
            .messages
            .iter()
            .all(|message| message.role != Role::Tool)
    );
    for (id, command) in [
        (
            "resume-known",
            HostCommand::Resume {
                session: session.clone(),
            },
        ),
        (
            "send-known",
            HostCommand::Send {
                session: session.clone(),
                text: "new input".into(),
            },
        ),
    ] {
        let result = host
            .command(request(id, command, Some(snapshot.generation)))
            .await;
        assert_eq!(result, Err(HostError::UnprojectedEffects));
    }
    let after = host.snapshot(&session).await.unwrap();
    assert_eq!(after.generation, snapshot.generation);
    assert_eq!(after.turn_id, snapshot.turn_id);
    assert_eq!(
        fs::read_to_string(data.join("fixture-receipts")).unwrap(),
        "confirmed\n"
    );
    restarted.stop(&data).await;
}

#[tokio::test]
async fn steer_is_rejected_when_domain_is_completing() {
    let root = tempfile::tempdir().unwrap();
    let runtime = RuntimeBuilder::new(root.path().join("runtime"))
        .build(
            Agent::new(Arc::new(FixtureModel), ModelRef::new("fixture", "fixture")),
            ToolMode::FullAccess,
        )
        .await
        .unwrap();
    let interactions = HostInteractions::default();
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let domain = FixtureDomain {
        interactions: interactions.clone(),
        receipts: root.path().join("receipt"),
        requires_label: false,
        completing: Some(barrier.clone()),
    };
    let runtime = Arc::new(runtime);
    let session = runtime.engine.create().await.unwrap();
    let host = RuntimeHost::new(runtime.clone(), Arc::new(domain), interactions);
    let receipt = host
        .command(request(
            "send",
            HostCommand::Send {
                session: session.clone(),
                text: "first".into(),
            },
            None,
        ))
        .await
        .unwrap();
    tokio::time::timeout(LIMIT, barrier.wait()).await.unwrap();
    let result = tokio::time::timeout(
        LIMIT,
        host.command(request(
            "steer",
            HostCommand::Steer {
                session: session.clone(),
                text: "late".into(),
            },
            Some(receipt.generation),
        )),
    )
    .await
    .unwrap();
    barrier.wait().await;
    assert_eq!(result, Err(HostError::NotActive));
    until(|| async {
        let snapshot = host.snapshot(&session).await.unwrap();
        (snapshot.status == SessionStatus::Completed).then_some(())
    })
    .await;
    host.shutdown().await.unwrap();

    // Starting the next turn drains any leftover journal rows.
    let next = runtime
        .engine
        .start(&session, Message::user_input("second"))
        .await
        .unwrap();
    let history = runtime.engine.history(&session).await.unwrap();
    assert!(!history.iter().any(|msg| msg.text_content() == "late"));
    next.finish(TaskOutcome::Completed).await.unwrap();
}
