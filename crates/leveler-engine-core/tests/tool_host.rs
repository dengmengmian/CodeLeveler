use async_trait::async_trait;
use leveler_core::{ToolCallId, TurnId};
use leveler_engine_core::{PersistentEngine, TurnInteraction, tool_host::*};
use leveler_model::{Message, ToolCall, ToolDefinition};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Counter {
    applied: AtomicUsize,
    asks: AtomicUsize,
    generation: AtomicUsize,
}

#[async_trait]
impl ToolAuthority for Counter {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![ToolDefinition {
            name: "add".into(),
            description: "Safe read only".into(),
            input_schema: json!({"type":"object","additionalProperties":false,"required":["n"],"properties":{"n":{"type":"integer","minimum":1}}}),
        }]
    }
    async fn resolve(&self, _: &ToolCall) -> Result<ResourceAction, String> {
        Ok(ResourceAction {
            version: 1,
            authority: "test.counter".into(),
            resource: "total".into(),
            action: "increment".into(),
            generation: self.generation.load(SeqCst) as u64,
            access: Access::Write,
        })
    }
    async fn invoke(&self, call: AdmittedCall<'_>, _: CancellationToken) -> ToolExecution {
        self.applied.fetch_add(
            call.call().arguments["n"].as_u64().unwrap() as usize,
            SeqCst,
        );
        ToolExecution::Applied {
            content: "ok".into(),
            evidence: "counter.readback".into(),
        }
    }
}
#[async_trait]
impl TurnInteraction for Counter {
    type Request = Proposal;
    type Answer = Approval;
    async fn ask(&self, _: &TurnId, request: &Proposal) -> Approval {
        self.asks.fetch_add(1, SeqCst);
        if request.command_id == "changed" {
            self.generation.fetch_add(1, SeqCst);
        }
        request.answer(request.command_id != "deny")
    }
}
fn add(n: u32) -> ToolCall {
    ToolCall {
        id: ToolCallId::new("call"),
        name: "add".into(),
        arguments: json!({"n":n}),
    }
}

#[tokio::test]
async fn only_the_bound_command_runs_and_metadata_never_grants_access() {
    let dir = tempfile::tempdir().unwrap();
    leveler_core::private_fs::restrict_dir(dir.path()).unwrap();
    let engine = PersistentEngine::open(dir.path()).await.unwrap();
    let session = engine.create().await.unwrap();
    let turn = engine
        .start(&session, Message::user_input("test"))
        .await
        .unwrap();
    let counter = Counter::default();
    let host = SecureToolHost::new(&turn, &counter, &counter, ToolMode::Assisted);
    for (id, n) in [
        ("invalid", 0),
        ("deny", 1),
        ("changed", 1),
        ("allowed", 2),
        ("allowed", 2),
        ("allowed", 3),
    ] {
        let _ = host.dispatch(id, add(n), CancellationToken::new()).await;
    }
    assert_eq!(counter.applied.load(SeqCst), 2);
    assert_eq!(counter.asks.load(SeqCst), 3);
}

#[derive(Default)]
struct Reuse(std::sync::Mutex<Option<Approval>>);

#[async_trait]
impl TurnInteraction for Reuse {
    type Request = Proposal;
    type Answer = Approval;
    async fn ask(&self, _: &TurnId, request: &Proposal) -> Approval {
        if request.command_id == "expired" {
            std::future::pending::<()>().await;
        }
        self.0
            .lock()
            .unwrap()
            .replace(request.answer(true))
            .unwrap_or_else(|| request.answer(true))
    }
}

#[tokio::test]
async fn another_session_cannot_use_the_same_approval_and_expired_requests_stay_closed() {
    let dir = tempfile::tempdir().unwrap();
    leveler_core::private_fs::restrict_dir(dir.path()).unwrap();
    let engine = PersistentEngine::open(dir.path()).await.unwrap();
    let authority = Counter::default();
    let approvals = Reuse::default();
    for denied in [false, true] {
        let session = engine.create().await.unwrap();
        let turn = engine
            .start(&session, Message::user_input("test"))
            .await
            .unwrap();
        let host = SecureToolHost::new(&turn, &authority, &approvals, ToolMode::RequestApproval);
        let result = host
            .dispatch("same", add(1), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.is_error, denied);
        let record = engine
            .operation(&session, &OperationScope::operation_id(&session, "same"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(record.key.admission, "approval.required");
        let host = host.with_timeout(std::time::Duration::from_millis(100));
        assert!(
            host.dispatch("expired", add(1), CancellationToken::new())
                .await
                .is_err()
        );
        let record = engine
            .operation(&session, &OperationScope::operation_id(&session, "expired"))
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            record.state,
            OperationState::Settled(OperationResult {
                outcome: OperationOutcome::CancelledBeforeDispatch,
                ..
            })
        ));
    }
    assert_eq!(authority.applied.load(SeqCst), 1);
}

#[tokio::test]
async fn one_concurrent_proposal_but_distinct_rounds_can_reuse_provider_ids() {
    use leveler_agent_core::ToolRuntime;
    let dir = tempfile::tempdir().unwrap();
    leveler_core::private_fs::restrict_dir(dir.path()).unwrap();
    let engine = PersistentEngine::open(dir.path()).await.unwrap();
    let session = engine.create().await.unwrap();
    let turn = engine
        .start(&session, Message::user_input("test"))
        .await
        .unwrap();
    let counter = Counter::default();
    let host = SecureToolHost::new(&turn, &counter, &counter, ToolMode::Assisted);
    let run = || host.execute_at_step(add(1), 1, CancellationToken::new());
    let (a, b) = tokio::join!(run(), run());
    assert_ne!(a.is_ok(), b.is_ok());
    let full = SecureToolHost::new(&turn, &counter, &counter, ToolMode::FullAccess);
    full.execute_at_step(add(2), 2, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(counter.asks.load(SeqCst), 1);
    assert_eq!(counter.applied.load(SeqCst), 3);
}
