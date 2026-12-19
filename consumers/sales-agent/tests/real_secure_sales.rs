//! Real model selection, typed approval, loopback authority and cross-process recovery.

#[path = "secure_sales/authority.rs"]
mod authority;

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use authority::{
    ORDER_ID, QUANTITY, Reservation, ReservationAuthority, ReservationService, TOOL, read_receipts,
};
use leveler_agent_core::{
    AgentCoreError, AgentEvent, ModelRound, ModelRoundObserver, ToolRuntime,
    run_model_round_observed,
};
use leveler_core::{SessionId, TurnId};
use leveler_engine_core::{
    ActiveTurn, EngineError, PersistentEngine, TaskOutcome, TurnInteraction,
    envelope::{EventPayload, MechanicalEvent},
    model_request::{ModelCallKind, ModelRequestRecord},
    tool_host::{
        Access, Approval, OperationOutcome, OperationState, Proposal, SecureToolHost, ToolMode,
    },
};
use leveler_model::{
    ContentPart, FinishReason, Message, ModelAttempt, ModelRef, ModelRequest, ModelRuntime, Role,
    ToolChoice, ToolResultContent,
};
use sales_agent_consumer::real_registry;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

const ROUTE: &str = "https://taotoken.net/api/v1";
const TEST: &str = "real_sales_host_authorizes_and_recovers_reservation";
const PHASE: &str = "R5_SECURE_SALES_PHASE";
const AUTHORITY: &str = "R5_SECURE_SALES_ADDR";
const RECEIPTS: &str = "receipts.jsonl";
const CHECKPOINT: &str = "checkpoint.json";
const UNACKNOWLEDGED_EXIT: i32 = 71;
const COMMAND: &str = "reserve-one-order";

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Decision {
    operation_id: String,
    command_id: String,
    call_id: String,
    session: SessionId,
    turn: TurnId,
    fingerprint: String,
    allow: bool,
}

struct Decide {
    allow: bool,
    decisions: Mutex<Vec<Decision>>,
}

#[async_trait]
impl TurnInteraction for Decide {
    type Request = Proposal;
    type Answer = Approval;

    async fn ask(&self, turn: &TurnId, request: &Proposal) -> Approval {
        assert!(
            read_receipts(Path::new(RECEIPTS)).is_empty(),
            "authority called before approval"
        );
        assert_eq!(request.command_id, COMMAND);
        assert_eq!(&request.turn_id, turn);
        assert_eq!(request.resource.resource, ORDER_ID);
        assert_eq!(request.resource.action, "reserve");
        assert_eq!(request.resource.generation, 1);
        assert!(matches!(request.resource.access, Access::Write));
        assert!(!request.fingerprint.is_empty());
        self.decisions.lock().unwrap().push(Decision {
            operation_id: request.operation_id.clone(),
            command_id: request.command_id.clone(),
            call_id: request.call_id.clone(),
            session: request.session_id.clone(),
            turn: request.turn_id.clone(),
            fingerprint: request.fingerprint.clone(),
            allow: self.allow,
        });
        request.answer(self.allow)
    }
}

#[derive(Debug, thiserror::Error)]
enum RunError {
    #[error(transparent)]
    Agent(#[from] AgentCoreError),
    #[error(transparent)]
    Engine(#[from] EngineError),
}

struct AttemptWriter<'a, 'b> {
    turn: &'a ActiveTurn<'b>,
    model: ModelRef,
    attempts: usize,
    streamed: bool,
}

#[async_trait]
impl ModelRoundObserver for AttemptWriter<'_, '_> {
    type Error = RunError;

    fn on_event(&mut self, event: AgentEvent) {
        self.streamed |= matches!(event, AgentEvent::AssistantDelta(text) if !text.is_empty());
    }

    async fn on_attempt(&mut self, attempt: ModelAttempt) -> Result<(), RunError> {
        let record =
            ModelRequestRecord::from_attempt(&attempt, &self.model, ModelCallKind::Round, None);
        self.turn.record_model_request(&record).await?;
        self.attempts += 1;
        Ok(())
    }
}

async fn observed_round(
    turn: &ActiveTurn<'_>,
    model_runtime: &dyn ModelRuntime,
    request: ModelRequest,
) -> (ModelRound, bool) {
    let profile = model_runtime.profile(&request.model).await.unwrap();
    let mut observer = AttemptWriter {
        turn,
        model: ModelRef::new(request.model.provider.clone(), profile.model_id),
        attempts: 0,
        streamed: false,
    };
    let round =
        run_model_round_observed(model_runtime, request, &turn.cancellation(), &mut observer)
            .await
            .unwrap();
    assert!(observer.attempts >= 1);
    assert!(round.usage.input_tokens > 0 && round.usage.output_tokens > 0);
    println!(
        "R5_SALES_REAL_PROVIDER finish={:?} in={} out={} retries={} ttft_ms={:?}",
        round.finish_reason,
        round.usage.input_tokens,
        round.usage.output_tokens,
        round.retry_count,
        round.ttft_ms,
    );
    (round, observer.streamed)
}

#[derive(Debug, Serialize, Deserialize)]
struct Checkpoint {
    pid: u32,
    mode: String,
    decision: Decision,
    reply: Option<String>,
}

fn assert_operation(state: &OperationState, phase: &str, id: &str) {
    match (state, phase) {
        (OperationState::Settled(result), "allow") => {
            assert_eq!(result.outcome, OperationOutcome::Applied);
            assert_eq!(result.evidence, id);
        }
        (OperationState::Settled(result), "deny") => {
            assert_eq!(result.outcome, OperationOutcome::Denied);
        }
        (OperationState::Unresolved, "unknown") => {}
        (state, phase) => panic!("{phase}: incorrect persisted operation state {state:?}"),
    }
}

async fn first_process(engine: &PersistentEngine, phase: &str) {
    let session = engine.create().await.unwrap();
    let task = format!(
        "Use the reserve_sale tool once to reserve exactly {QUANTITY} units for the synthetic order \
         {ORDER_ID}. Call the tool in the current response. After its result, state \
         RESERVATION_APPLIED if the tool confirmed the reservation, or RESERVATION_DENIED if \
         approval was refused. Never substitute a different order.",
    );
    let turn = engine
        .start(&session, Message::user_input(task))
        .await
        .unwrap();
    let authority = ReservationAuthority {
        addr: std::env::var(AUTHORITY).unwrap().parse().unwrap(),
    };
    let approver = Decide {
        allow: phase != "deny",
        decisions: Mutex::new(Vec::new()),
    };
    let host = SecureToolHost::new(&turn, &authority, &approver, ToolMode::Assisted);
    let (runtime, model) = real_registry("TAOTOKEN_API_KEY", ROUTE).unwrap();
    let mut messages = vec![Message::text(
        Role::System,
        "You operate a synthetic sales reservation service. Work only through the actual tool. \
         Do not fabricate an approval or an outcome.",
    )];
    messages.extend(engine.history(&session).await.unwrap());
    let mut request = ModelRequest::new(model.clone(), messages.clone());
    request.tools = host.definitions();
    request.tool_choice = ToolChoice::Auto;
    let (first, _) = observed_round(&turn, runtime.as_ref(), request).await;
    assert_eq!(first.finish_reason, FinishReason::ToolCalls);
    let mut calls = first.tool_calls();
    assert_eq!(calls.len(), 1);
    let call = calls.pop().unwrap();
    assert_eq!(call.name, TOOL);
    assert_eq!(
        serde_json::from_value::<Reservation>(call.arguments.clone()).unwrap(),
        Reservation::expected()
    );
    let call_id = call.id.clone();
    turn.append(std::slice::from_ref(&first.message))
        .await
        .unwrap();
    let reply = host
        .dispatch(COMMAND, call.clone(), turn.cancellation())
        .await;
    let operation_id = approver.decisions.lock().unwrap()[0].operation_id.clone();
    {
        let decisions = approver.decisions.lock().unwrap();
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0].session, session);
        assert_eq!(decisions[0].call_id, call_id.as_str());
    }
    let operation = engine
        .operation(&session, &operation_id)
        .await
        .unwrap()
        .unwrap();
    assert_operation(&operation.state, phase, &operation_id);
    {
        let decision = &approver.decisions.lock().unwrap()[0];
        assert_eq!(operation.key.session_id, decision.session);
        assert_eq!(operation.key.turn_id, decision.turn);
        assert_eq!(operation.key.command_id, decision.command_id);
        assert_eq!(operation.key.call_id, decision.call_id);
        assert_eq!(operation.key.fingerprint, decision.fingerprint);
        assert_eq!(operation.key.generation, 1);
        assert_eq!(operation.key.admission, "approval.assisted");
    }
    let foreign_session = engine.create().await.unwrap();
    assert!(
        engine
            .operation(&foreign_session, &operation_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        host.dispatch(COMMAND, call, turn.cancellation())
            .await
            .is_err(),
        "the same operation must not return to approval or execution"
    );
    assert_eq!(approver.decisions.lock().unwrap().len(), 1);
    assert_eq!(
        read_receipts(Path::new(RECEIPTS)).len(),
        usize::from(phase != "deny")
    );

    let mut answer = None;
    if phase == "unknown" {
        assert!(
            reply.is_err(),
            "lost acknowledgement must not be reported as success or definitive failure"
        );
    } else {
        let reply = reply.unwrap();
        assert_eq!(reply.is_error, phase == "deny");
        let tool_message = Message::from_parts(
            Role::Tool,
            vec![ContentPart::ToolResult {
                result: ToolResultContent {
                    call_id,
                    content: reply.content,
                    is_error: reply.is_error,
                },
            }],
            None,
        );
        turn.append(std::slice::from_ref(&tool_message))
            .await
            .unwrap();
        messages.extend([first.message, tool_message]);
        let mut request = ModelRequest::new(model, messages);
        request.tool_choice = ToolChoice::None;
        let (last, streamed) = observed_round(&turn, runtime.as_ref(), request).await;
        assert_eq!(last.finish_reason, FinishReason::Stop);
        assert!(streamed && last.tool_calls().is_empty());
        let expected = if phase == "allow" {
            "RESERVATION_APPLIED"
        } else {
            "RESERVATION_DENIED"
        };
        assert!(last.message.text_content().trim().contains(expected));
        turn.append(std::slice::from_ref(&last.message))
            .await
            .unwrap();
        answer = Some(expected.to_string());
    }
    let mut decisions = approver.decisions.into_inner().unwrap();
    let checkpoint = Checkpoint {
        pid: std::process::id(),
        mode: phase.into(),
        decision: decisions.pop().unwrap(),
        reply: answer,
    };
    let serialized = serde_json::to_vec_pretty(&checkpoint).unwrap();
    std::fs::write(CHECKPOINT, serialized).unwrap();
    if phase == "unknown" {
        // End this OS process without finishing the now-ambiguous turn.
        // The separate recovery process owns the sole decision to close it.
        std::process::exit(UNACKNOWLEDGED_EXIT);
    }
    turn.finish(TaskOutcome::Completed).await.unwrap();
}

async fn reopened_process(engine: &PersistentEngine) {
    let checkpoint: Checkpoint =
        serde_json::from_slice(&std::fs::read(CHECKPOINT).unwrap()).unwrap();
    let session = &checkpoint.decision.session;
    let id = &checkpoint.decision.operation_id;
    assert_ne!(std::process::id(), checkpoint.pid);
    if checkpoint.mode == "unknown" {
        assert!(engine.recover(session).await.unwrap());
        assert!(
            !engine.recover(session).await.unwrap(),
            "recovery is idempotent"
        );
    }
    let events = engine.events(session).await.unwrap();
    let outcomes: Vec<_> = events
        .iter()
        .filter_map(|event| match event.payload {
            EventPayload::Mechanical(MechanicalEvent::TaskFinished { outcome }) => Some(outcome),
            _ => None,
        })
        .collect();
    let expected = if checkpoint.mode == "unknown" {
        TaskOutcome::Interrupted
    } else {
        TaskOutcome::Completed
    };
    assert_eq!(outcomes, vec![expected]);
    let operation = engine.operation(session, id).await.unwrap().unwrap();
    assert_operation(&operation.state, &checkpoint.mode, id);
    let model_requests = engine.model_requests(session).await.unwrap();
    assert_eq!(
        model_requests.len(),
        if checkpoint.mode == "unknown" { 1 } else { 2 }
    );
    assert!(
        model_requests
            .iter()
            .all(|row| row.input_tokens > 0 && row.output_tokens > 0)
    );
    assert_eq!(
        read_receipts(Path::new(RECEIPTS)).len(),
        usize::from(checkpoint.mode != "deny")
    );
    println!(
        "R5_SALES_REOPEN mode={} first_pid={} second_pid={} terminal={expected:?} ledger={:?} provider_attempts={}",
        checkpoint.mode,
        checkpoint.pid,
        std::process::id(),
        operation.state,
        model_requests.len()
    );
}

async fn child(root: &Path, mode: &str, service: &ReservationService, evidence: Option<&Path>) {
    let secret =
        std::env::var("TAOTOKEN_API_KEY").expect("authorized test provider key is configured");
    assert!(!secret.is_empty());
    let home = root.join("home");
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            TEST,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .current_dir(root)
        .env_clear()
        .env(PHASE, mode)
        .env(AUTHORITY, service.addr.to_string())
        .env("HOME", &home)
        .env("PATH", "/usr/bin:/bin")
        .env("TAOTOKEN_API_KEY", &secret)
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(120), command.output())
        .await
        .expect("sales child must settle")
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).replace(&secret, "[redacted]");
    let stderr = String::from_utf8_lossy(&output.stderr).replace(&secret, "[redacted]");
    print!("{stdout}");
    if let Some(evidence) = evidence {
        let name = if mode == "reopen" { "reopen" } else { "first" };
        let stage = evidence.join(name);
        std::fs::create_dir(&stage).unwrap();
        std::fs::write(stage.join("console.txt"), format!("{stdout}{stderr}")).unwrap();
        for (source, destination) in [
            (CHECKPOINT, CHECKPOINT),
            (RECEIPTS, RECEIPTS),
            ("runtime/runtime.sqlite", "runtime.sqlite"),
            ("runtime/runtime.sqlite-wal", "runtime.sqlite-wal"),
            ("runtime/runtime.sqlite-shm", "runtime.sqlite-shm"),
        ] {
            let source = root.join(source);
            if source.exists() {
                std::fs::copy(source, stage.join(destination)).unwrap();
            }
        }
    }
    let expected = if mode == "unknown" {
        UNACKNOWLEDGED_EXIT
    } else {
        0
    };
    assert_eq!(output.status.code(), Some(expected), "{mode}: {stderr}");
}

#[tokio::test]
#[ignore = "real authorized Provider; synthetic local authority only"]
async fn real_sales_host_authorizes_and_recovers_reservation() {
    if let Ok(phase) = std::env::var(PHASE) {
        let engine = PersistentEngine::open(Path::new("runtime")).await.unwrap();
        if phase == "reopen" {
            reopened_process(&engine).await;
        } else {
            first_process(&engine, &phase).await;
        }
        return;
    }

    let fixture = tempfile::tempdir().unwrap();
    let output = std::env::var_os("LEVELER_SALES_SECURE_EVIDENCE").map(PathBuf::from);
    if let Some(output) = &output {
        std::fs::create_dir(output).unwrap();
    }
    for mode in ["allow", "deny", "unknown"] {
        let root = fixture.path().join(mode);
        std::fs::create_dir_all(root.join("home")).unwrap();
        let evidence = output.as_ref().map(|output| output.join(mode));
        if let Some(evidence) = &evidence {
            std::fs::create_dir(evidence).unwrap();
        }
        let service = ReservationService::start(root.join(RECEIPTS), mode == "unknown").await;
        child(&root, mode, &service, evidence.as_deref()).await;
        let decisions = std::fs::read(root.join(CHECKPOINT)).unwrap();
        let receipt: Checkpoint = serde_json::from_slice(&decisions).unwrap();
        assert_eq!(receipt.mode, mode);
        assert_eq!(receipt.decision.allow, mode != "deny");
        let events = read_receipts(&root.join(RECEIPTS));
        assert_eq!(events.len(), usize::from(mode != "deny"));
        if let Some(event) = events.first() {
            assert_eq!(event.operation_id, receipt.decision.operation_id);
            assert_eq!(event.reservation, Reservation::expected());
        }
        child(&root, "reopen", &service, evidence.as_deref()).await;
        assert_eq!(
            read_receipts(&root.join(RECEIPTS)),
            events,
            "reopen has no authority replay"
        );
        if let Some(evidence) = &evidence {
            std::fs::write(
                evidence.join("business-receipts.json"),
                serde_json::to_vec_pretty(&events).unwrap(),
            )
            .unwrap();
        }
    }
}
