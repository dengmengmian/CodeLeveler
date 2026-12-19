//! Real-provider Sales audit across two OS processes and one persistent session.

use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use leveler_agent_core::{
    Agent, AgentCoreError, AgentEvent, AgentHarness, BasicHarness, Flow, LoopContext, LoopStop,
    ModelRoundObserver, ModelStepLimits, StopReason, run_model_round_observed,
};
use leveler_core::{EventId, SessionId, TurnId};
use leveler_engine_core::{
    ActiveTurn, EngineError, PersistentEngine, TaskOutcome,
    envelope::{DomainEvent, EventEnvelope, EventPayload, MechanicalEvent},
    model_request::{ModelCallKind, ModelRequestRecord},
};
use leveler_model::{
    FinishReason, Message, ModelAttempt, ModelRef, ModelRequest, ModelRuntime, Role, ToolCall,
    ToolChoice, ToolDefinition,
};
use sales_agent_consumer::{
    SYSTEM_CONTEXT, SalesTools, Summary, Validation, dataset, oracle, real_registry,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::process::Command;

const TEST_NAME: &str = "real_sales_audit_reopens_in_a_second_process";
const PHASE: &str = "R4_SALES_AUDIT_PHASE";
const SESSION: &str = "R4_SALES_AUDIT_SESSION";
const REFERENCE: &str = "R4_SALES_AUDIT_REFERENCE";
const TAOTOKEN: &str = "https://taotoken.net/api/v1";

#[derive(Debug, thiserror::Error)]
enum SalesError {
    #[error(transparent)]
    Agent(#[from] AgentCoreError),
    #[error(transparent)]
    Engine(#[from] EngineError),
}

struct LedgerObserver<'a, 'turn> {
    turn: &'a ActiveTurn<'turn>,
    route: ModelRef,
    attempts: usize,
    streamed: bool,
}

impl<'a, 'turn> LedgerObserver<'a, 'turn> {
    async fn new(
        turn: &'a ActiveTurn<'turn>,
        runtime: &dyn ModelRuntime,
        model: &ModelRef,
    ) -> Self {
        let profile = runtime.profile(model).await.unwrap();
        Self {
            turn,
            route: ModelRef::new(model.provider.clone(), profile.model_id),
            attempts: 0,
            streamed: false,
        }
    }

    async fn record(&mut self, attempt: &ModelAttempt) -> Result<(), SalesError> {
        let record =
            ModelRequestRecord::from_attempt(attempt, &self.route, ModelCallKind::Round, None);
        self.turn.record_model_request(&record).await?;
        self.attempts += 1;
        Ok(())
    }
}

#[async_trait]
impl ModelRoundObserver for LedgerObserver<'_, '_> {
    type Error = SalesError;

    fn on_event(&mut self, event: AgentEvent) {
        self.streamed |= matches!(event, AgentEvent::AssistantDelta(text) if !text.is_empty());
    }

    async fn on_attempt(&mut self, attempt: ModelAttempt) -> Result<(), SalesError> {
        self.record(&attempt).await
    }
}

struct DurableSalesHarness<'a, 'turn> {
    tools: BasicHarness<SalesTools>,
    observer: LedgerObserver<'a, 'turn>,
}

#[async_trait]
impl AgentHarness for DurableSalesHarness<'_, '_> {
    type Stop = LoopStop;
    type Error = SalesError;

    fn tool_definitions(&self) -> Vec<ToolDefinition> {
        self.tools.tool_definitions()
    }

    fn on_event(&mut self, event: AgentEvent) {
        self.observer.on_event(event);
    }

    async fn on_model_attempt(
        &mut self,
        _ctx: &mut LoopContext,
        attempt: &ModelAttempt,
    ) -> Result<(), SalesError> {
        self.observer.record(attempt).await
    }

    async fn execute_calls(
        &mut self,
        ctx: &mut LoopContext,
        assistant: Message,
        calls: Vec<ToolCall>,
        messages: &mut Vec<Message>,
    ) -> Result<Flow<Self::Stop>, SalesError> {
        Ok(self
            .tools
            .execute_calls(ctx, assistant, calls, messages)
            .await?)
    }

    async fn on_stop(
        &mut self,
        ctx: &mut LoopContext,
        stop: LoopStop,
    ) -> Result<LoopStop, SalesError> {
        Ok(self.tools.on_stop(ctx, stop).await?)
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Audit {
    total_revenue_cents: i64,
    east_closed_cents: i64,
    west_closed_cents: i64,
    anomaly_ids: Vec<String>,
    review_code: String,
}

impl Audit {
    fn expected(reference: String) -> Self {
        let (summary, validation) = oracle(&dataset());
        let mut anomaly_ids = [
            validation.duplicate_id,
            validation.missing_region,
            validation.negative_revenue,
        ]
        .concat();
        anomaly_ids.sort();
        Self {
            total_revenue_cents: summary.total_revenue_cents,
            east_closed_cents: summary.regions["east"].closed_revenue_cents,
            west_closed_cents: summary.regions["west"].closed_revenue_cents,
            anomaly_ids,
            review_code: reference,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct EventIdentity {
    id: EventId,
    sequence: i64,
}

#[derive(Debug, Serialize, Deserialize)]
struct Checkpoint {
    pid: u32,
    session: SessionId,
    turn: TurnId,
    events: Vec<EventIdentity>,
    prior_events: Vec<EventIdentity>,
    history_len: usize,
    requests: Vec<String>,
    prior_requests: Vec<String>,
    answer: Option<Audit>,
}

fn identities(events: &[EventEnvelope], session: &SessionId) -> Vec<EventIdentity> {
    events
        .iter()
        .zip(1..)
        .map(|(event, expected_sequence)| {
            assert_eq!(&event.session_id, session);
            assert_eq!(event.sequence, expected_sequence);
            EventIdentity {
                id: event.id.clone(),
                sequence: event.sequence,
            }
        })
        .collect()
}

fn terminal_outcomes(events: &[EventEnvelope]) -> Vec<TaskOutcome> {
    events
        .iter()
        .filter_map(|event| match event.payload {
            EventPayload::Mechanical(MechanicalEvent::TaskFinished { outcome }) => Some(outcome),
            _ => None,
        })
        .collect()
}

async fn first_process(engine: &PersistentEngine, reference: String) -> Checkpoint {
    let session = engine.create().await.unwrap();
    let prompt = Message::user_input(format!(
        "Start an audit under review code {}. Call sales_validate and sales_summary for the whole          dataset. Summarize the anomaly IDs and the exact revenue totals in cents.",
        reference
    ));
    let turn = engine.start(&session, prompt.clone()).await.unwrap();
    let turn_id = turn.id().clone();
    let history = engine.history(&session).await.unwrap();
    assert_eq!(history, vec![prompt]);

    let (runtime, model) = real_registry("TAOTOKEN_API_KEY", TAOTOKEN).unwrap();
    let (tools, calls) = SalesTools::new(dataset());
    let mut harness = DurableSalesHarness {
        tools: BasicHarness::new(tools),
        observer: LedgerObserver::new(&turn, runtime.as_ref(), &model).await,
    };
    let agent = Agent::new(runtime, model).with_limits(ModelStepLimits {
        model_step_ceiling: Some(8),
        ..ModelStepLimits::default()
    });
    let mut input = vec![Message::text(Role::System, SYSTEM_CONTEXT)];
    input.extend(history);
    let prefix_len = input.len();
    let report = agent
        .run(input, &mut harness, turn.cancellation())
        .await
        .unwrap();
    assert_eq!(report.reason, StopReason::ModelEnd);
    assert!(report.model_steps >= 2);
    assert!(harness.observer.streamed);
    let attempts = harness.observer.attempts;
    drop(harness);
    {
        let calls = calls.lock().unwrap();
        let (summary, validation) = oracle(&dataset());
        assert!(calls.iter().all(|call| !call.is_error));
        let actual = |name| &calls.iter().find(|call| call.name == name).unwrap().content;
        assert_eq!(
            serde_json::from_str::<Summary>(actual("sales_summary")).unwrap(),
            summary
        );
        assert_eq!(
            serde_json::from_str::<Validation>(actual("sales_validate")).unwrap(),
            validation
        );
    }

    turn.append(&report.messages[prefix_len..]).await.unwrap();
    let domain = DomainEvent {
        namespace: "sales.audit".into(),
        name: "initial_review".into(),
        version: 1,
        payload: json!(Audit::expected(reference))
            .as_object()
            .unwrap()
            .clone(),
    };
    let received = turn.emit(domain.clone()).await.unwrap();
    assert_eq!(received.payload, EventPayload::Domain(domain));
    turn.finish(TaskOutcome::Yielded).await.unwrap();
    let events = engine.events(&session).await.unwrap();
    assert!(events.iter().any(|event| event == &received));
    assert_eq!(terminal_outcomes(&events), vec![TaskOutcome::Yielded]);
    let history = engine.history(&session).await.unwrap();
    assert_eq!(history, report.messages[1..]);
    let ledger = engine.model_requests(&session).await.unwrap();
    assert!(ledger.len() >= 2);
    assert_eq!(ledger.len(), attempts);
    assert!(ledger.iter().all(|row| {
        row.turn_id.as_deref() == Some(turn_id.as_str())
            && row.provider == "taotoken"
            && row.model == "deepseek-flash"
            && row.kind == ModelCallKind::Round
            && row.provider_request_id.is_none()
    }));
    assert!(
        ledger
            .iter()
            .any(|row| row.input_tokens > 0 && row.output_tokens > 0)
    );
    Checkpoint {
        pid: std::process::id(),
        events: identities(&events, &session),
        session,
        turn: turn_id,
        prior_events: vec![],
        requests: ledger.into_iter().map(|row| row.id).collect(),
        prior_requests: vec![],
        history_len: history.len(),
        answer: None,
    }
}

async fn resumed_process(engine: &PersistentEngine, session: SessionId) -> Checkpoint {
    let prior = engine.events(&session).await.unwrap();
    let prior_ledger = engine.model_requests(&session).await.unwrap();
    assert_eq!(terminal_outcomes(&prior), vec![TaskOutcome::Yielded]);
    let resumed_history = engine.history(&session).await.unwrap();
    assert!(
        resumed_history
            .iter()
            .any(|message| message.role == Role::Tool)
    );
    let turn = engine.start(
        &session,
        Message::user_input(concat!(
            "Resume the audit from the past conversation. Give the exact totals and review code. ",
            "Return a bare JSON object with fields total_revenue_cents, east_closed_cents, ",
            "west_closed_cents, anomaly_ids (sorted array), review_code. Do not call tools.",
        )),
    ).await.unwrap();
    let turn_id = turn.id().clone();
    let window = engine.history(&session).await.unwrap();
    assert!(window.starts_with(&resumed_history));
    assert_eq!(window.len(), resumed_history.len() + 1);
    let (runtime, model) = real_registry("TAOTOKEN_API_KEY", TAOTOKEN).unwrap();
    let mut observer = LedgerObserver::new(&turn, runtime.as_ref(), &model).await;
    let mut request = ModelRequest::new(model, window.clone());
    request.tool_choice = ToolChoice::None;
    let cancellation = turn.cancellation();
    let output = run_model_round_observed(runtime.as_ref(), request, &cancellation, &mut observer)
        .await
        .unwrap();
    assert_eq!(output.finish_reason, FinishReason::Stop);
    assert!(observer.streamed && output.usage.input_tokens > 0 && output.usage.output_tokens > 0);
    let attempts = observer.attempts;
    drop(observer);
    let text = output.message.text_content();
    let answer: Audit = serde_json::from_str(text.trim())
        .unwrap_or_else(|error| panic!("resumed answer {error}: {text}"));

    turn.append(std::slice::from_ref(&output.message))
        .await
        .unwrap();
    turn.finish(TaskOutcome::Completed).await.unwrap();

    let events = engine.events(&session).await.unwrap();
    assert!(events.starts_with(&prior));
    assert_eq!(
        terminal_outcomes(&events),
        vec![TaskOutcome::Yielded, TaskOutcome::Completed]
    );
    let history = engine.history(&session).await.unwrap();
    assert!(history.starts_with(&window));
    assert_eq!(history.last(), Some(&output.message));
    assert_eq!(history.len(), window.len() + 1);
    let ledger = engine.model_requests(&session).await.unwrap();
    assert!(ledger.starts_with(&prior_ledger));
    assert_eq!(ledger.len(), prior_ledger.len() + attempts);
    assert!(
        ledger[prior_ledger.len()..]
            .iter()
            .all(|row| row.turn_id.as_deref() == Some(turn_id.as_str()))
    );
    let final_row = ledger.last().unwrap();
    assert_eq!(final_row.input_tokens, output.usage.input_tokens);
    assert_eq!(final_row.output_tokens, output.usage.output_tokens);
    assert_eq!(final_row.ttft_ms, output.ttft_ms);
    assert_eq!(final_row.finish_reason.as_deref(), Some("stop"));
    assert!(final_row.cost_usd_micros.is_none());
    println!(
        "R4_SALES_PROVIDER usage_in={} usage_out={} cached={} ttft_ms={:?}",
        output.usage.input_tokens,
        output.usage.output_tokens,
        output.usage.cached_input_tokens,
        output.ttft_ms
    );
    Checkpoint {
        pid: std::process::id(),
        prior_events: identities(&prior, &session),
        requests: ledger.into_iter().map(|row| row.id).collect(),
        prior_requests: prior_ledger.into_iter().map(|row| row.id).collect(),
        events: identities(&events, &session),
        session,
        turn: turn_id,
        history_len: history.len(),
        answer: Some(answer),
    }
}

async fn child(root: &Path, phase: &str, inherited: (&str, &str)) -> Checkpoint {
    let binary = std::env::current_exe().unwrap();
    let mut command = Command::new(binary);
    command
        .args([
            "--exact",
            TEST_NAME,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .current_dir(root)
        .env(PHASE, phase)
        .env_remove(REFERENCE)
        .env_remove(SESSION)
        .env(inherited.0, inherited.1)
        .env_remove("LEVELER_HOME")
        .env_remove("LEVELER_CONFIG_DIR")
        .env("HOME", root.join("home"))
        .env("PATH", "/usr/bin:/bin")
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(180), command.output())
        .await
        .expect("sales process timed out")
        .unwrap();
    print!("{}", String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "{phase}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&std::fs::read(root.join(format!("{phase}.json"))).unwrap()).unwrap()
}

#[tokio::test]
#[ignore = "real provider: needs TAOTOKEN_API_KEY and spends real tokens"]
async fn real_sales_audit_reopens_in_a_second_process() {
    if let Ok(phase) = std::env::var(PHASE) {
        let engine = PersistentEngine::open(Path::new("runtime")).await.unwrap();
        let result = match phase.as_str() {
            "initial" => first_process(&engine, std::env::var(REFERENCE).unwrap()).await,
            "resumed" => {
                resumed_process(&engine, SessionId::new(std::env::var(SESSION).unwrap())).await
            }
            _ => panic!("unknown sales test phase"),
        };
        std::fs::write(
            format!("{phase}.json"),
            serde_json::to_vec(&result).unwrap(),
        )
        .unwrap();
        return;
    }

    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("home")).unwrap();
    std::fs::create_dir(root.path().join("runtime")).unwrap();
    let reference = format!("REVIEW-{}", EventId::generate());
    let first = child(root.path(), "initial", (REFERENCE, &reference)).await;
    let second = child(root.path(), "resumed", (SESSION, first.session.as_str())).await;
    assert_eq!(first.session, second.session);
    assert_ne!(first.pid, second.pid);
    assert_ne!(first.turn, second.turn);
    assert_eq!(first.events, second.prior_events);
    assert_eq!(first.requests, second.prior_requests);
    assert!(
        second.requests.starts_with(&first.requests)
            && second.requests.len() > first.requests.len()
    );
    assert!(second.events.starts_with(&first.events) && second.events.len() > first.events.len());
    assert_eq!(second.history_len, first.history_len + 2);
    let expected = Audit::expected(reference);
    assert_eq!(second.answer.as_ref(), Some(&expected));
    println!("R4_SALES_ORACLE {expected:?}");
    println!(
        "R4_SALES_RECOVERY_OK first_pid={} second_pid={} session={} turns={},{} events={}->{} history={}->{} requests={}->{}",
        first.pid,
        second.pid,
        first.session,
        first.turn,
        second.turn,
        first.events.len(),
        second.events.len(),
        first.history_len,
        second.history_len,
        first.requests.len(),
        second.requests.len(),
    );
}
