//! Typed admission and durable dispatch. Only the host supplies authorities.
use crate::{ActiveTurn, EngineError, ExecutionFence, PersistentEngine, TurnInteraction};
use async_trait::async_trait;
use leveler_agent_core::{ToolOutcome, ToolRuntime, ToolRuntimeError};
use leveler_core::{OwnershipToken, SessionId, TurnId};
use leveler_model::{ToolCall, ToolDefinition};
use leveler_storage::operation::{DispatchClaim, OperationError, OperationKey, OperationStore};
pub use leveler_storage::operation::{
    Operation, OperationOutcome, OperationResult, OperationState,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Access {
    Read,
    Write,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolMode {
    FullAccess,
    Assisted,
    RequestApproval,
}

/// Canonical identity resolved from the actual resource, never from tool metadata.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ResourceAction {
    pub version: u16,
    pub authority: String,
    pub resource: String,
    pub action: String,
    pub generation: u64,
    pub access: Access,
}

#[async_trait]
pub trait ToolAuthority: Send + Sync {
    fn definitions(&self) -> Vec<ToolDefinition>;
    async fn resolve(&self, call: &ToolCall) -> Result<ResourceAction, String>;
    /// Recheck the resource generation at the point of access.
    async fn invoke(&self, call: AdmittedCall<'_>, cancel: CancellationToken) -> ToolExecution;
}

pub enum ToolExecution {
    Executed { content: String, evidence: String },
    Applied { content: String, evidence: String },
    NoEffect { content: String },
    Unknown,
}

/// Opaque, single-use invocation. There is no public constructor.
pub struct AdmittedCall<'a> {
    call: &'a ToolCall,
    resource: &'a ResourceAction,
    operation_id: &'a str,
    turn: &'a ActiveTurn<'a>,
}

impl AdmittedCall<'_> {
    pub fn session_id(&self) -> &SessionId {
        self.turn.session_id()
    }
    pub fn turn_id(&self) -> &TurnId {
        self.turn.id()
    }
    pub fn generation(&self) -> u64 {
        self.turn.generation()
    }
    pub fn call(&self) -> &ToolCall {
        self.call
    }
    pub fn resource(&self) -> &ResourceAction {
        self.resource
    }
    pub fn operation_id(&self) -> &str {
        self.operation_id
    }
}

pub struct Proposal {
    id: String,
    pub operation_id: String,
    pub command_id: String,
    pub call_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub resource: ResourceAction,
    pub fingerprint: String,
}
pub struct Approval {
    id: String,
    allow: bool,
}
impl Proposal {
    pub fn answer(&self, allow: bool) -> Approval {
        Approval {
            id: self.id.clone(),
            allow,
        }
    }
}

/// A turn-bound journal shared by domain adapters and the standalone host.
#[derive(Clone)]
pub struct OperationScope {
    store: Arc<dyn OperationStore>,
    token: OwnershipToken,
    session: SessionId,
    turn: TurnId,
}

fn digest(value: impl Serialize) -> String {
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, &value).expect("operation identity is serializable");
    format!("{:x}", hash.finalize())
}

impl OperationScope {
    pub fn owner_epoch(&self) -> u64 {
        self.token.owner_epoch.get()
    }
    pub fn turn_id(&self) -> &TurnId {
        &self.turn
    }
    pub fn operation_id(session: &SessionId, command: &str) -> String {
        digest((session, command))
    }

    /// Providers can reuse a call id in another round or child.
    pub fn command_id(turn: &TurnId, actor: &str, step: u32, call_id: &str) -> String {
        digest((turn, actor, step, call_id))
    }

    pub fn new(
        store: Arc<dyn OperationStore>,
        token: OwnershipToken,
        session: SessionId,
        turn: TurnId,
    ) -> Self {
        Self {
            store,
            token,
            session,
            turn,
        }
    }
    pub async fn prepare(
        &self,
        command_id: &str,
        actor: &str,
        call: &ToolCall,
        action: &ResourceAction,
        admission: &str,
    ) -> Result<PendingOperation, OperationError> {
        let resource_hash = digest(action);
        let key = OperationKey {
            id: Self::operation_id(&self.session, command_id),
            session_id: self.session.clone(),
            turn_id: self.turn.clone(),
            command_id: command_id.into(),
            call_id: call.id.to_string(),
            actor: actor.into(),
            run_id: self.turn.to_string(),
            action: action.action.clone(),
            generation: action.generation,
            attempt: 1,
            admission: admission.into(),
            fingerprint: digest((
                &self.session,
                &self.token.task_id,
                &self.token.boot_id,
                self.owner_epoch(),
                &self.turn,
                actor,
                command_id,
                &resource_hash,
                admission,
                call,
            )),
            resource_hash,
        };
        self.store.prepare(&self.token, &key).await?;
        Ok(PendingOperation {
            scope: self.clone(),
            key,
        })
    }
}

fn operation_fault(error: OperationError) -> ToolRuntimeError {
    match error {
        OperationError::Storage(_) => fault("operation storage unavailable"),
        _ => fault(error),
    }
}

fn fault(error: impl std::fmt::Display) -> ToolRuntimeError {
    ToolRuntimeError::new(error.to_string())
}

pub struct PendingOperation {
    scope: OperationScope,
    key: OperationKey,
}
pub struct DispatchPermit(PendingOperation);

impl PendingOperation {
    pub async fn refuse(self, cancelled: bool) -> Result<(), OperationError> {
        let outcome = if cancelled {
            OperationOutcome::CancelledBeforeDispatch
        } else {
            OperationOutcome::Denied
        };
        self.settle(outcome, "not_dispatched").await
    }

    async fn settle(self, outcome: OperationOutcome, evidence: &str) -> Result<(), OperationError> {
        self.scope
            .store
            .settle(
                &self.scope.token,
                &self.key,
                &OperationResult {
                    outcome,
                    evidence: evidence.into(),
                },
            )
            .await?;
        Ok(())
    }

    pub async fn claim(self) -> Result<DispatchPermit, OperationError> {
        match self
            .scope
            .store
            .begin_dispatch(&self.scope.token, &self.key)
            .await?
        {
            DispatchClaim::Acquired => Ok(DispatchPermit(self)),
            DispatchClaim::Existing(_) => Err(OperationError::AlreadyPrepared),
        }
    }
}

impl DispatchPermit {
    pub async fn executed(self, evidence: &str) -> Result<(), OperationError> {
        self.0.settle(OperationOutcome::Executed, evidence).await
    }
    pub fn id(&self) -> &str {
        &self.0.key.id
    }
    pub async fn applied(self, evidence: &str) -> Result<(), OperationError> {
        self.0.settle(OperationOutcome::Applied, evidence).await
    }
    pub async fn no_effect(self, evidence: &str) -> Result<(), OperationError> {
        self.0.settle(OperationOutcome::NoEffect, evidence).await
    }
    pub async fn unknown(self) -> Result<(), OperationError> {
        self.0
            .scope
            .store
            .mark_unknown(&self.0.scope.token, &self.0.key)
            .await?;
        Ok(())
    }
}

impl PersistentEngine {
    pub async fn operation(
        &self,
        session: &SessionId,
        id: &str,
    ) -> Result<Option<Operation>, EngineError> {
        Ok(OperationStore::get(&self.db, session, id).await?)
    }
}

pub struct SecureToolHost<'a> {
    turn: &'a ActiveTurn<'a>,
    authority: &'a dyn ToolAuthority,
    approver: &'a dyn TurnInteraction<Request = Proposal, Answer = Approval>,
    mode: ToolMode,
    timeout: Duration,
}

impl<'a> SecureToolHost<'a> {
    pub fn new(
        turn: &'a ActiveTurn<'a>,
        authority: &'a dyn ToolAuthority,
        approver: &'a dyn TurnInteraction<Request = Proposal, Answer = Approval>,
        mode: ToolMode,
    ) -> Self {
        Self {
            turn,
            authority,
            approver,
            mode,
            timeout: Duration::from_secs(300),
        }
    }

    pub(crate) fn command_id(&self, step: u32, call: &ToolCall) -> String {
        OperationScope::command_id(self.turn.id(), "main", step, call.id.as_str())
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub async fn dispatch(
        &self,
        command_id: &str,
        call: ToolCall,
        cancel: CancellationToken,
    ) -> Result<ToolOutcome, ToolRuntimeError> {
        let lookup = || {
            let mut matches = self
                .authority
                .definitions()
                .into_iter()
                .filter(|d| d.name == call.name);
            let definition = matches.next()?;
            matches.next().is_none().then_some(definition)
        };
        let Some(definition) = lookup() else {
            return Ok(ToolOutcome::error("unknown tool"));
        };
        let schema = jsonschema::validator_for(&definition.input_schema)
            .map_err(|_| fault("invalid tool schema"))?;
        if !schema.is_valid(&call.arguments) {
            return Ok(ToolOutcome::error("invalid arguments"));
        }
        let signal = self.turn.cancellation();
        let resolve = async {
            self.turn
                .ownership_fence()
                .ensure_current()
                .await
                .map_err(fault)?;
            self.authority
                .resolve(&call)
                .await
                .map_err(|_| fault("resource unavailable"))
        };
        let resource = tokio::select! {
            biased;
            () = signal.cancelled() => return Err(fault("turn cancelled")),
            () = cancel.cancelled() => return Err(fault("call cancelled")),
            result = tokio::time::timeout(self.timeout, resolve) => result.map_err(|_| fault("resolution timed out"))??,
        };
        if resource.version != 1
            || [&resource.resource, &resource.authority, &resource.action]
                .iter()
                .any(|v| v.trim().is_empty())
        {
            return Ok(ToolOutcome::error("unsupported resource"));
        }
        let (admission, ask) = match (self.mode, resource.access) {
            (ToolMode::FullAccess, _) => ("policy.full", false),
            (ToolMode::Assisted, Access::Read) => ("policy.read", false),
            (ToolMode::Assisted, Access::Write) => ("approval.assisted", true),
            (ToolMode::RequestApproval, _) => ("approval.required", true),
        };
        let pending = self
            .turn
            .operations()
            .prepare(command_id, "main", &call, &resource, admission)
            .await
            .map_err(operation_fault)?;
        let authorize = async {
            if ask {
                let request = Proposal {
                    id: pending.key.fingerprint.clone(),
                    operation_id: pending.key.id.clone(),
                    session_id: pending.key.session_id.clone(),
                    turn_id: self.turn.id().clone(),
                    call_id: call.id.to_string(),
                    command_id: command_id.into(),
                    resource: resource.clone(),
                    fingerprint: pending.key.fingerprint.clone(),
                };
                let answer = self
                    .turn
                    .ask(self.approver, &request)
                    .await
                    .map_err(fault)?;
                if answer.id != request.id || !answer.allow {
                    return Ok(false);
                }
            }
            // Approval may outlive the resource or a registry refresh.
            Ok::<_, ToolRuntimeError>(
                self.authority.resolve(&call).await.as_ref() == Ok(&resource)
                    && lookup().as_ref() == Some(&definition),
            )
        };
        let decision = tokio::select! {
            biased;
            () = signal.cancelled() => Err(fault("turn cancelled")),
            () = cancel.cancelled() => Err(fault("call cancelled")),
            result = tokio::time::timeout(self.timeout, authorize) => result.unwrap_or_else(|_| Err(fault("approval timed out"))),
        };
        match decision {
            Ok(true) => {}
            Ok(false) => {
                pending.refuse(false).await.map_err(operation_fault)?;
                return Ok(ToolOutcome::error("approval denied or resource changed"));
            }
            Err(error) => {
                pending.refuse(true).await.map_err(operation_fault)?;
                return Err(error);
            }
        }
        let permit = pending.claim().await.map_err(operation_fault)?;
        let admitted = AdmittedCall {
            call: &call,
            resource: &resource,
            operation_id: permit.id(),
            turn: self.turn,
        };
        let child = signal.child_token();
        let _guard = child.clone().drop_guard();
        let result = tokio::select! {
            biased;
            () = signal.cancelled() => ToolExecution::Unknown,
            () = cancel.cancelled() => ToolExecution::Unknown,
            result = tokio::time::timeout(self.timeout, self.authority.invoke(admitted, child)) => result.unwrap_or(ToolExecution::Unknown),
        };
        let outcome = match result {
            ToolExecution::Executed { content, evidence } => {
                permit.executed(&evidence).await.map_err(operation_fault)?;
                ToolOutcome::ok(content)
            }
            ToolExecution::Applied { content, evidence } => {
                permit.applied(&evidence).await.map_err(operation_fault)?;
                ToolOutcome::ok(content)
            }
            ToolExecution::NoEffect { content } => {
                permit
                    .no_effect("authority.no_effect")
                    .await
                    .map_err(operation_fault)?;
                ToolOutcome::error(content)
            }
            ToolExecution::Unknown => {
                permit.unknown().await.map_err(operation_fault)?;
                return Err(fault(
                    "operation outcome unknown; reconcile before retrying",
                ));
            }
        };
        if outcome.content.len() > 1024 * 1024 {
            return Err(fault("tool result exceeds limit; see operation record"));
        }
        Ok(outcome)
    }
}

#[async_trait]
impl ToolRuntime for SecureToolHost<'_> {
    fn definitions(&self) -> Vec<ToolDefinition> {
        self.authority.definitions()
    }
    async fn execute(
        &self,
        call: ToolCall,
        cancellation: CancellationToken,
    ) -> Result<ToolOutcome, ToolRuntimeError> {
        self.execute_at_step(call, 0, cancellation).await
    }

    async fn execute_at_step(
        &self,
        call: ToolCall,
        step: u32,
        cancellation: CancellationToken,
    ) -> Result<ToolOutcome, ToolRuntimeError> {
        let command_id = self.command_id(step, &call);
        let mut facts = serde_json::json!({"step":step,"call_id":call.id,"tool":call.name,"command_id":command_id});
        self.turn
            .runtime_event("tool_started", facts.clone())
            .await
            .map_err(fault)?;
        let result = self.dispatch(&command_id, call, cancellation).await;
        facts["is_error"] = serde_json::json!(!result.as_ref().is_ok_and(|out| !out.is_error));
        self.turn
            .runtime_event("tool_finished", facts)
            .await
            .map_err(fault)?;
        result
    }
}
