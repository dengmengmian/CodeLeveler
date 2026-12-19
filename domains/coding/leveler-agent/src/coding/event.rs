//! Mapping the loop's events onto the engine's durable vocabulary.
//!
//! The harness owns this direction: the engine defines what it persists, and
//! the agent says which of its own events mean what. Putting it here is what
//! keeps `EngineEvent` free of any agent type.

use leveler_engine::EngineEvent;

use crate::AgentEvent;

/// Convert the executor's event stream 1:1. `Finished` becomes the transient
/// [`EngineEvent::RunFinished`]; the turn runner emits the real
/// [`EngineEvent::TurnFinished`] with turn identity and stop reason.
impl From<AgentEvent> for EngineEvent {
    fn from(event: AgentEvent) -> Self {
        use AgentEvent as A;
        match event {
            A::StreamAttemptStarted => EngineEvent::StreamAttemptStarted,
            A::AssistantDelta(text) => EngineEvent::AssistantDelta { text },
            A::ReasoningStarted => EngineEvent::ReasoningStarted,
            A::ReasoningDelta(text) => EngineEvent::ReasoningDelta { text },
            A::ReasoningCompleted { elapsed_ms } => EngineEvent::ReasoningCompleted { elapsed_ms },
            A::RuleDelivery { audit } => EngineEvent::RuleDelivery { audit },
            A::SkillDelivery { audit } => EngineEvent::SkillDelivery { audit },
            A::AssistantText { text, reasoning } => {
                EngineEvent::AssistantMessage { text, reasoning }
            }
            A::DeliveryCommitted {
                text,
                stop,
                model_steps,
                modified_files,
                transcript_ordinal,
                verification,
            } => EngineEvent::DeliveryCommitted {
                text,
                stop,
                model_steps,
                modified_files,
                transcript_ordinal,
                verification,
            },
            A::ToolCall {
                id,
                name,
                arguments,
                parallel,
                model_step,
            } => EngineEvent::ToolCallStarted {
                call_id: id,
                name,
                arguments,
                parallel,
                // Stamped by the caller that owns the registry; see
                // `coding::turn::forward_event`.
                risk: None,
                // The top-level loop's own call; a delegated one arrives as a
                // ChildToolEvent and carries its agent id.
                agent_id: None,
                model_step,
            },
            A::ToolResult {
                id,
                name,
                is_error,
                preview,
                applied_diff,
                exit_code,
                stop,
                // The engine event is the durable/UI projection; it already
                // carries the exit code and the stop reason. The structured
                // execution status is consumed by the CLI's JSONL stream (the
                // benchmark's telemetry), which reads `AgentEvent` directly.
                execution_status: _,
            } => EngineEvent::ToolCallFinished {
                call_id: id,
                name,
                is_error,
                preview,
                agent_id: None,
                applied_diff,
                exit_code,
                stop,
            },
            A::ToolTaskOutcome {
                id,
                outcome,
                agent_id,
            } => EngineEvent::ToolTaskOutcome {
                call_id: id,
                outcome,
                agent_id,
            },
            A::ToolImages { id, images, error } => EngineEvent::ToolCallImages {
                call_id: id,
                images,
                error,
            },
            // Only the reverse projection (durable history → renderer) produces
            // this variant. Mapping it back preserves the marker's one durable
            // spelling instead of inventing a second encoding.
            A::ToolOutcomeUnknown { id, name, preview } => EngineEvent::ToolCallFinished {
                call_id: id,
                name,
                is_error: true,
                preview,
                agent_id: None,
                applied_diff: None,
                exit_code: None,
                stop: None,
            },
            A::BackgroundTaskStarted {
                call_id,
                task_id,
                program,
                args,
                lifetime,
            } => EngineEvent::BackgroundTaskStarted {
                call_id,
                task_id,
                program,
                args,
                lifetime,
            },
            A::ToolOutput { id, stream, text } => EngineEvent::ToolCallOutput {
                call_id: id,
                stream: match stream {
                    leveler_execution::OutputStream::Stdout => "stdout",
                    leveler_execution::OutputStream::Stderr => "stderr",
                }
                .to_string(),
                chunk: text,
            },
            A::WorkspaceSnapshot { call_id, snapshot } => {
                EngineEvent::WorkspaceSnapshotCreated { call_id, snapshot }
            }
            A::Usage {
                input_tokens,
                output_tokens,
                cached_input_tokens,
                reasoning_tokens,
            } => EngineEvent::TokenUsage {
                input_tokens,
                output_tokens,
                cached_input_tokens,
                reasoning_tokens,
            },
            A::ContextUsage { accounting } => EngineEvent::ContextUsage { accounting },
            A::Compacted { from, to } => EngineEvent::Compacted { from, to },
            A::ContextCompaction { ledger } => EngineEvent::ContextCompaction { ledger: *ledger },
            A::AdvisoryStarted { kind } => EngineEvent::AdvisoryStarted {
                kind: kind.as_key().to_string(),
            },
            A::ModelRetrying {
                attempt,
                max_attempts,
                delay_ms,
                error,
            } => EngineEvent::ModelRetrying {
                attempt,
                max_attempts,
                delay_ms,
                error,
            },
            A::CommandProgress { label, elapsed_ms } => {
                EngineEvent::CommandProgress { label, elapsed_ms }
            }

            A::FinalizationStarted => EngineEvent::FinalizationStarted {
                at: leveler_core::now(),
            },
            A::FinalizationPhaseStarted { phase } => EngineEvent::FinalizationPhaseStarted {
                phase,
                at: leveler_core::now(),
            },
            A::FinalizationPhaseFinished { phase, elapsed_ms } => {
                EngineEvent::FinalizationPhaseFinished {
                    phase,
                    at: leveler_core::now(),
                    elapsed_ms,
                }
            }
            A::PlanUpdated {
                steps,
                created,
                call_id,
            } => EngineEvent::PlanUpdated {
                steps,
                created,
                call_id,
            },
            A::GoalIntercepted { kind, detail } => EngineEvent::GoalIntercepted { kind, detail },
            A::RuntimeInjection {
                kind,
                role,
                model_step,
                forces_continuation,
            } => EngineEvent::RuntimeInjection {
                kind,
                role,
                model_step,
                forces_continuation,
            },
            A::DelegationStage { action, detail } => {
                EngineEvent::DelegationStage { action, detail }
            }
            A::EvidenceLedgerUpdated { ledger } => EngineEvent::EvidenceLedgerUpdated { ledger },
            A::RegisteredCheckStarted {
                call_id,
                fingerprint,
                registrations,
                order,
                mutation_ops,
            } => EngineEvent::RegisteredCheckStarted {
                call_id,
                fingerprint,
                registrations,
                order,
                mutation_ops,
            },
            A::CommandExecutionVersions {
                call_id,
                started_mutation_ops,
                returned_mutation_ops,
                executed_tests,
            } => EngineEvent::CommandExecutionVersions {
                call_id,
                started_mutation_ops,
                returned_mutation_ops,
                executed_tests,
            },
            A::ProgressUpdated { ledger } => EngineEvent::ProgressUpdated { ledger },
            A::ContextSnapshot {
                messages,
                through_ordinal,
            } => EngineEvent::ContextSnapshot {
                messages,
                through_ordinal,
            },
            A::SubAgentStarted {
                id,
                nickname,
                role,
                task,
                profile_id,
                profile_role,
                read_only,
                spec,
            } => EngineEvent::SubAgentStarted {
                id,
                nickname,
                role,
                task,
                profile_id,
                profile_role,
                read_only,
                spec,
            },
            // Durable-only: the drive loop intercepts this and writes the
            // row. Nothing downstream renders it, and the child's running
            // totals already reach the screen as SubAgentProgress. Mapping it
            // to that keeps the conversion total without inventing an engine
            // event nobody consumes.
            A::SubAgentModelRequest { record } => EngineEvent::SubAgentProgress {
                id: record.agent_id.clone().unwrap_or_default(),
                active: true,
                input_tokens: record.usage.input_tokens.min(u32::MAX as u64) as u32,
                output_tokens: record.usage.output_tokens.min(u32::MAX as u64) as u32,
                cached_input_tokens: record.usage.cached_input_tokens.min(u32::MAX as u64) as u32,
            },
            A::SubAgentProgress {
                id,
                active,
                input_tokens,
                output_tokens,
                cached_input_tokens,
            } => EngineEvent::SubAgentProgress {
                id,
                active,
                input_tokens,
                output_tokens,
                cached_input_tokens,
            },
            A::SubAgentFinished {
                id,
                nickname,
                ok,
                summary,
                contribution,
                outcome,
                stop,
                limit,
            } => EngineEvent::SubAgentFinished {
                id,
                nickname,
                ok,
                summary,
                contribution,
                outcome,
                stop,
                limit,
            },
            A::SubAgentActivity {
                id,
                phase,
                tool,
                preview,
                is_error,
            } => EngineEvent::SubAgentActivity {
                id,
                phase,
                tool,
                preview,
                is_error,
            },
            A::Finished(text) => EngineEvent::RunFinished { text },
        }
    }
}
