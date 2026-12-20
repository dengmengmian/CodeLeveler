//! Shared composition and the standalone domain adapter for the agent kernel.
use crate::{
    ActiveTurn, EngineBoot, EngineError, ExecutionFence, PersistentEngine, TaskOutcome,
    TurnInteraction,
    envelope::DomainEvent,
    model_request::{ModelCallKind, ModelRequestRecord},
    runtime_boot::{RuntimeBootLease, StateDirBootLiveness},
    runtime_identity::{RuntimeIdentityError, load_or_create_runtime_id},
    tool_host::{Approval, Proposal, SecureToolHost, ToolAuthority, ToolMode},
};
use async_trait::async_trait;
use leveler_agent_core::{
    Agent, AgentCoreError, AgentEvent, AgentHarness, Flow, LoopContext, LoopStop, StopReason,
    ToolRuntime, dispatch_calls_at_step,
};
use leveler_core::{BootId, RuntimeId};
use leveler_model::{Message, ModelAttempt, ToolCall, ToolDefinition};
use serde_json::json;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
};

/// Store and identity used together for every fenced engine operation.
/// Products may extend the same database with their domain-specific ports.
pub struct EngineBinding<'a, D> {
    pub database: &'a D,
    pub runtime_id: RuntimeId,
    pub boot: EngineBoot,
}

pub struct RuntimeBuilder {
    pub(crate) dir: PathBuf,
    identity: OnceLock<RuntimeId>,
    process: Mutex<Option<RuntimeBootLease>>,
}

impl RuntimeBuilder {
    pub fn new(state_dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: state_dir.into(),
            identity: OnceLock::new(),
            process: Mutex::new(None),
        }
    }

    pub fn identity(&self) -> Result<RuntimeId, RuntimeIdentityError> {
        if let Some(id) = self.identity.get() {
            return Ok(id.clone());
        }
        let id = load_or_create_runtime_id(&self.dir)?;
        Ok(self.identity.get_or_init(|| id).clone())
    }

    /// For hosts that own one lease across sessions and background services.
    pub fn process_boot_id(&self) -> std::io::Result<BootId> {
        let mut slot = self
            .process
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(lease) = slot.as_ref() {
            return Ok(lease.id().clone());
        }
        Ok(slot.insert(self.lease()?).id().clone())
    }

    pub fn started_boot_id(&self) -> Option<BootId> {
        self.process
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|lease| lease.id().clone())
    }

    pub fn lease(&self) -> std::io::Result<RuntimeBootLease> {
        RuntimeBootLease::acquire(&self.dir)
    }

    /// Products holding a process-wide lease bind their own stores to this boot.
    pub fn boot(&self, id: BootId) -> EngineBoot {
        EngineBoot {
            id,
            liveness: Arc::new(StateDirBootLiveness::new(&self.dir)),
        }
    }

    pub fn bind<'a, D: AsRef<leveler_storage::Database>>(
        &self,
        database: &'a D,
        boot: BootId,
    ) -> Result<EngineBinding<'a, D>, RuntimeIdentityError> {
        Ok(EngineBinding {
            database,
            runtime_id: self.identity()?,
            boot: self.boot(boot),
        })
    }

    pub async fn build(self, agent: Agent, mode: ToolMode) -> Result<Runtime, EngineError> {
        let engine = PersistentEngine::from_builder(self).await?;
        Ok(Runtime {
            engine,
            agent,
            mode,
        })
    }
}

/// Context and completion are domain decisions. The adapter owns durable facts.
#[async_trait]
pub trait RuntimeDomain: ToolAuthority {
    /// Initially receives the transcript. Later rounds receive the previous
    /// projection plus the new exchange and any admitted steering messages.
    async fn context(
        &self,
        turn: &ActiveTurn<'_>,
        history: Vec<Message>,
    ) -> Result<Vec<Message>, EngineError>;
    async fn complete(
        &self,
        turn: &ActiveTurn<'_>,
        stop: &LoopStop,
    ) -> Result<TaskOutcome, EngineError>;
    fn event(&self, _event: AgentEvent) {}
}

pub struct Runtime {
    pub engine: PersistentEngine,
    agent: Agent,
    mode: ToolMode,
}

impl Runtime {
    /// The caller retains the turn for concurrent steering, cancellation and
    /// terminal settlement. A transport disconnect does not own its lifetime.
    pub async fn run(
        &self,
        turn: &ActiveTurn<'_>,
        approver: &dyn TurnInteraction<Request = Proposal, Answer = Approval>,
        domain: &dyn RuntimeDomain,
    ) -> Result<TaskOutcome, EngineError> {
        if !std::ptr::eq(turn.engine, &self.engine) {
            return Err(EngineError::Config("foreign runtime turn".into()));
        }
        turn.ownership_fence()
            .ensure_current()
            .await
            .map_err(EngineError::StaleOwnership)?;
        let db = &self.engine.db;
        if db
            .has_unresolved_runtime_operations(turn.session_id())
            .await?
            || db.has_unprojected_effects(turn.session_id()).await?
        {
            return Err(EngineError::UnclosedTerminalBoundary(
                "prior tool outcome requires reconciliation".into(),
            ));
        }
        let agent = self.agent.for_turn();
        let mut adapter = DomainHarness {
            turn,
            domain,
            agent: &agent,
            tools: SecureToolHost::new(turn, domain, approver, self.mode),
        };
        let history = self.engine.history(turn.session_id()).await?;
        agent.run(history, &mut adapter, turn.cancellation()).await
    }
}

struct DomainHarness<'a> {
    turn: &'a ActiveTurn<'a>,
    domain: &'a dyn RuntimeDomain,
    agent: &'a Agent,
    tools: SecureToolHost<'a>,
}

impl From<AgentCoreError> for EngineError {
    fn from(error: AgentCoreError) -> Self {
        match error {
            AgentCoreError::Cancelled => Self::Cancelled,
            AgentCoreError::ContextExhausted(detail) => Self::ContextManagementFailure(detail),
            AgentCoreError::Model(model) => Self::Execution {
                detail: model.to_string(),
                model: Some(model),
            },
            other => Self::Execution {
                detail: other.to_string(),
                model: None,
            },
        }
    }
}

#[async_trait]
impl AgentHarness for DomainHarness<'_> {
    type Stop = TaskOutcome;
    type Error = EngineError;

    fn tool_definitions(&self) -> Vec<ToolDefinition> {
        self.tools.definitions()
    }
    fn on_event(&mut self, event: AgentEvent) {
        self.domain.event(event);
    }

    async fn on_round_start(
        &mut self,
        _: &mut LoopContext,
        messages: &mut Vec<Message>,
    ) -> Result<Flow<TaskOutcome>, EngineError> {
        messages.extend(self.turn.take_pending().await?);
        *messages = self
            .domain
            .context(self.turn, std::mem::take(messages))
            .await?;
        Ok(Flow::Continue)
    }

    async fn before_model_attempt(&mut self, _: &mut LoopContext) -> Result<(), EngineError> {
        self.turn
            .ownership_fence()
            .ensure_current()
            .await
            .map_err(EngineError::StaleOwnership)
    }

    async fn on_model_attempt(
        &mut self,
        ctx: &mut LoopContext,
        attempt: &ModelAttempt,
    ) -> Result<(), EngineError> {
        let record = ModelRequestRecord::from_attempt(
            attempt,
            self.agent.model(),
            ModelCallKind::Round,
            self.agent.request_shape().reasoning_effort,
        )
        .priced(self.agent.pricing());
        self.turn.record_model_request(&record).await?;
        self.turn
            .runtime_event(
                "model_attempt",
                json!({
                    "step": ctx.model_steps(),
                    "usage": attempt.usage,
                    "cost_usd_micros": record.cost_usd_micros
                }),
            )
            .await
    }

    async fn execute_calls(
        &mut self,
        ctx: &mut LoopContext,
        assistant: Message,
        calls: Vec<ToolCall>,
        messages: &mut Vec<Message>,
    ) -> Result<Flow<TaskOutcome>, EngineError> {
        let step = ctx.model_steps();
        let commands: Vec<_> = calls
            .iter()
            .map(|call| self.tools.command_id(step, call))
            .collect();
        let results = dispatch_calls_at_step(
            &self.tools,
            calls,
            Some(step),
            ctx.cancellation(),
            &mut |ev| self.domain.event(ev),
        )
        .await
        .map_err(AgentCoreError::from)?;
        self.turn
            .append_exchange(&assistant, &results, &commands)
            .await?;
        messages.push(results);
        Ok(Flow::Continue)
    }

    async fn on_quiet(
        &mut self,
        _: &mut LoopContext,
        assistant: Message,
        messages: &mut Vec<Message>,
    ) -> Result<Flow<TaskOutcome>, EngineError> {
        self.turn.append(&[assistant]).await?;
        let pending = self.turn.drain_before_completion().await?;
        if pending.is_empty() {
            return Ok(Flow::Continue);
        }
        messages.extend(pending);
        Ok(Flow::NextRound)
    }

    async fn on_stop(
        &mut self,
        _: &mut LoopContext,
        stop: LoopStop,
    ) -> Result<TaskOutcome, EngineError> {
        match stop.reason {
            StopReason::Cancelled => Ok(TaskOutcome::Cancelled),
            StopReason::ModelEnd => self.domain.complete(self.turn, &stop).await,
            _ => Ok(TaskOutcome::BudgetLimited),
        }
    }
}

impl ActiveTurn<'_> {
    pub(crate) async fn runtime_event(
        &self,
        name: &str,
        payload: serde_json::Value,
    ) -> Result<(), EngineError> {
        let serde_json::Value::Object(payload) = payload else {
            unreachable!("runtime event payloads are objects")
        };
        self.emit(DomainEvent {
            namespace: "runtime.agent".into(),
            name: name.into(),
            version: 1,
            payload,
        })
        .await?;
        Ok(())
    }
}
