//! Event rendering for the CLI: agent events in text or JSONL form.

use leveler_agent::{AdvisoryKind, AgentEvent};

use crate::cli::OutputFormat;

/// Hold one human-readable message until its boundary is known. A typed
/// continuation may extend it; tool execution and terminal events cannot.
/// JSONL consumers still receive the original fragments and injection facts.
#[derive(Default)]
pub(crate) struct TextMessage {
    pending: String,
    extending: bool,
    resumed: bool,
}

impl TextMessage {
    fn accept(&mut self, event: AgentEvent, mut emit: impl FnMut(AgentEvent)) {
        use leveler_agent::executor::RuntimeInjectionKind;
        match &event {
            AgentEvent::AssistantText { text, .. } => {
                if !text.is_empty() {
                    if !self.extending {
                        self.drain(&mut emit);
                    }
                    self.pending.push_str(text);
                    self.extending = false;
                }
                return;
            }
            AgentEvent::RuntimeInjection { kind, .. }
                if kind == RuntimeInjectionKind::LengthContinuation.as_key() =>
            {
                // A fresh process has no local copy of the earlier fragments.
                self.resumed |= self.pending.is_empty();
                self.extending = true;
            }
            AgentEvent::RuntimeInjection { kind, .. }
                if kind == RuntimeInjectionKind::LengthRecovery.as_key() =>
            {
                self.drain(&mut emit);
            }
            AgentEvent::DeliveryCommitted { text, .. } => {
                if self.resumed && !self.pending.is_empty() {
                    self.pending.clone_from(text);
                }
                self.drain(&mut emit);
            }
            // Chat announces finalization before committing the delivery.
            // On failure finish() still prints the observed fragment.
            AgentEvent::Finished(_) | AgentEvent::FinalizationStarted if self.resumed => {}
            AgentEvent::ToolCall { .. }
            | AgentEvent::ToolResult { .. }
            | AgentEvent::FinalizationStarted
            | AgentEvent::Finished(_) => self.drain(&mut emit),
            _ => {}
        }
        emit(event);
    }

    fn drain(&mut self, emit: &mut impl FnMut(AgentEvent)) {
        self.extending = false;
        self.resumed = false;
        if !self.pending.is_empty() {
            emit(AgentEvent::AssistantText {
                text: std::mem::take(&mut self.pending),
                reasoning: Vec::new(),
            });
        }
    }

    pub(crate) fn render(&mut self, event: AgentEvent, output: OutputFormat) {
        match output {
            OutputFormat::Text => self.accept(event, render_event_text),
            OutputFormat::Jsonl => render_event_jsonl(event),
        }
    }

    /// An error or cancellation can return without a Finished event.
    pub(crate) fn finish(&mut self) {
        self.drain(&mut render_event_text);
    }
}

fn render_event_text(event: AgentEvent) {
    match event {
        // The CLI renders whole messages, not token deltas.
        AgentEvent::StreamAttemptStarted => {}
        // Introspection only; `/context` in the TUI renders it. The CLI stream
        // stays a clean answer flow.
        AgentEvent::ContextUsage { .. } => {}
        // A model round is about to retry. Ephemeral connectivity, not a
        // transcript entry: a concise status line on stderr, so stdout stays a
        // clean answer stream for piping.
        AgentEvent::ModelRetrying {
            attempt,
            max_attempts,
            ..
        } => {
            eprintln!(
                "{} reconnecting ({attempt}/{max_attempts})",
                console::style("[network]").dim()
            );
        }
        AgentEvent::ToolTaskOutcome { id, outcome, .. } => {
            crate::output::outln!(
                "  {} {id} task_outcome: {}",
                console::style("•").yellow(),
                console::style(outcome.as_str()).dim()
            );
        }
        // Archived tool images are a graphical surface; the terminal shows
        // the call's text result, which already says the image loaded.
        AgentEvent::ToolImages { .. } => {}
        // A durable accounting row, intercepted by the drive loop. The child's
        // running totals reach the screen as SubAgentProgress instead.
        AgentEvent::SubAgentModelRequest { .. } => {}
        AgentEvent::AssistantDelta(_) => {}
        AgentEvent::ReasoningStarted => {}
        AgentEvent::ReasoningDelta(_) => {}
        AgentEvent::ReasoningCompleted { .. } => {}
        // Live command output; the finished tool result carries the record.
        AgentEvent::ToolOutput { .. } => {}
        AgentEvent::AssistantText { text, .. } => {
            if !text.trim().is_empty() {
                crate::output::outln!("{} {text}", console::style("»").cyan());
            }
        }
        AgentEvent::ToolCall {
            name, arguments, ..
        } => {
            crate::output::outln!(
                "{} {} {}",
                console::style("→").blue(),
                console::style(&name).bold(),
                console::style(&arguments).dim()
            );
        }
        AgentEvent::ToolResult {
            name,
            is_error,
            preview,
            ..
        } => {
            let mark = if is_error {
                console::style("✗").red()
            } else {
                console::style("✓").green()
            };
            crate::output::outln!("  {mark} {name}: {}", console::style(preview).dim());
        }
        // Unknown is its own terminal state: not a failure mark, not a success
        // mark, and never a cue to retry (the call may already have taken
        // effect).
        AgentEvent::ToolOutcomeUnknown { name, preview, .. } => {
            crate::output::outln!(
                "  {} {name}: {}",
                console::style("?").yellow(),
                console::style(preview).dim()
            );
        }
        AgentEvent::WorkspaceSnapshot { .. } => {}
        AgentEvent::Usage { .. } => {}
        AgentEvent::Compacted { from, to } => {
            crate::output::outln!(
                "  {} context compacted {from} → {to} messages",
                console::style("⋯").yellow()
            );
        }
        AgentEvent::ContextCompaction { .. } => {}
        AgentEvent::ContextSnapshot { .. } => {}
        AgentEvent::PlanUpdated { steps, .. } => {
            crate::output::outln!("{} plan", console::style("☰").blue());
            for s in steps {
                let mark = match s.status.as_str() {
                    "completed" => console::style("[x]").green(),
                    "in_progress" => console::style("[~]").yellow(),
                    _ => console::style("[ ]").dim(),
                };
                crate::output::outln!("  {mark} {}", s.step);
            }
        }
        AgentEvent::SubAgentStarted {
            nickname,
            role,
            task,
            ..
        } => {
            crate::output::outln!(
                "{} sub-agent {}[{role}] started: {task}",
                console::style("↗").magenta(),
                console::style(&nickname).cyan().bold()
            );
        }
        AgentEvent::SubAgentProgress {
            id,
            active,
            input_tokens,
            output_tokens,
            ..
        } => {
            let state = if active { "running" } else { "waiting" };
            crate::output::outln!(
                "{} sub-agent {id} {state} · ↑ {input_tokens} · ↓ {output_tokens}",
                console::style("↻").magenta()
            );
        }
        AgentEvent::SubAgentFinished {
            nickname,
            ok,
            summary,
            ..
        } => {
            let mark = if ok {
                console::style("↘").green()
            } else {
                console::style("↘").red()
            };
            crate::output::outln!("{mark} sub-agent {nickname}: {summary}");
        }
        AgentEvent::SubAgentActivity {
            id,
            phase,
            tool,
            preview,
            is_error,
        } => {
            let mark = if is_error {
                console::style("·").red()
            } else {
                console::style("·").magenta()
            };
            let preview = if preview.is_empty() {
                String::new()
            } else {
                format!(" {}", console::style(&preview).dim())
            };
            crate::output::outln!("{mark} sub-agent {id} {phase} {tool}{preview}");
        }
        AgentEvent::GoalIntercepted { kind, detail } => {
            crate::output::outln!(
                "  {} gate refused {kind}: {}",
                console::style("⛔").yellow(),
                console::style(detail).dim()
            );
        }
        AgentEvent::DelegationStage { action, detail } => {
            crate::output::outln!(
                "  {} delegation {action} {}",
                console::style("⑂").cyan(),
                console::style(detail).dim()
            );
        }
        AgentEvent::EvidenceLedgerUpdated { ledger } => {
            crate::output::outln!(
                "  {} evidence ledger · mut={} intercepts={}",
                console::style("📒").blue(),
                ledger.mutations.len(),
                ledger.intercepts.len()
            );
        }
        AgentEvent::RegisteredCheckStarted { .. } => {}
        // Internal evidence plumbing; the durable event log carries it.
        AgentEvent::CommandExecutionVersions { .. } => {}
        AgentEvent::ProgressUpdated { ledger } => {
            if ledger.closing || ledger.no_progress_streak > 0 {
                crate::output::outln!(
                    "  {} progress · closing={} streak={}",
                    console::style("📈").blue(),
                    ledger.closing,
                    ledger.no_progress_streak,
                );
            }
        }
        AgentEvent::AdvisoryStarted { kind } => {
            // Closeout model round trips after the visible answer; name the
            // wait instead of showing a bare "waiting for model".
            let label = match kind {
                AdvisoryKind::ContextCompaction => "compacting context",
                AdvisoryKind::CloseoutNudge(reason) => match reason {
                    leveler_agent::closeout::CloseoutReason::GoalUnresolved => {
                        "nudge: goal unresolved"
                    }
                    leveler_agent::closeout::CloseoutReason::PlanUnresolved => {
                        "nudge: plan still open"
                    }
                    leveler_agent::closeout::CloseoutReason::TaskUnregistered => {
                        "nudge: refused task declaration, user request still open"
                    }
                    leveler_agent::closeout::CloseoutReason::EmptyAnswer => "nudge: empty answer",
                    leveler_agent::closeout::CloseoutReason::GoalSettledDelivery => {
                        "goal settled; asking for the final answer"
                    }
                },
            };
            crate::output::outln!("  {} {label}", console::style("⋯").yellow());
        }
        AgentEvent::CommandProgress { label, elapsed_ms } => {
            // Long-command heartbeat so headless runs aren't a silent wait.
            crate::output::outln!(
                "  {} 运行 {label} · {}s",
                console::style("⋯").yellow(),
                elapsed_ms / 1000
            );
        }
        AgentEvent::FinalizationStarted => {
            crate::output::outln!("{} finalizing", console::style("⋯").yellow());
        }
        AgentEvent::FinalizationPhaseStarted { phase } => {
            crate::output::outln!("  {} finalizing: {phase}", console::style("⋯").yellow());
        }
        AgentEvent::FinalizationPhaseFinished { .. } => {}
        AgentEvent::RuntimeInjection {
            kind,
            role,
            model_step,
            forces_continuation,
        } => {
            use leveler_agent::executor::RuntimeInjectionKind;
            if kind == RuntimeInjectionKind::LengthContinuation.as_key()
                || kind == RuntimeInjectionKind::LengthRecovery.as_key()
            {
                eprintln!("  {} 正在继续生成", console::style("↺").dim());
                return;
            }
            // Headless runs print it so a harness-bought round is visible in
            // a transcript instead of looking like the model's own cadence.
            let forced = if forces_continuation { " forced" } else { "" };
            crate::output::outln!(
                "  {} harness {kind} ({role}, step {model_step}{forced})",
                console::style("↺").dim()
            );
        }
        // The tool result already reports the start in prose; this durable
        // fact is not a transcript line of its own.
        AgentEvent::BackgroundTaskStarted { .. } => {}
        // The text was already printed by its `AssistantText`; this durable
        // decision is evidence, not a transcript line of its own.
        AgentEvent::DeliveryCommitted { .. } => {}
        // Durable local audit evidence. It has no presentation surface; the
        // event log keeps the typed fact for later inspection.
        AgentEvent::RuleDelivery { .. } => {}
        // Durable local audit evidence; the status line and the event log carry
        // it, not the answer stream.
        AgentEvent::SkillDelivery { .. } => {}
        AgentEvent::Finished(_) => {}
    }
}

fn render_event_jsonl(event: AgentEvent) {
    if matches!(
        event,
        AgentEvent::RegisteredCheckStarted { .. } | AgentEvent::CommandExecutionVersions { .. }
    ) {
        return;
    }
    emit_jsonl(event_jsonl(event));
}

fn event_jsonl(event: AgentEvent) -> serde_json::Value {
    match event {
        AgentEvent::StreamAttemptStarted => {
            serde_json::json!({ "type": "stream_attempt_started" })
        }
        AgentEvent::ContextUsage { accounting } => serde_json::json!({
            "type": "context_usage",
            "accounting": accounting,
        }),
        // Structured connectivity, never a pre-formatted UI string: a consumer
        // decides how to show it.
        AgentEvent::ModelRetrying {
            attempt,
            max_attempts,
            delay_ms,
            ..
        } => serde_json::json!({
            "type": "model_retrying",
            "attempt": attempt,
            "max_attempts": max_attempts,
            "delay_ms": delay_ms,
        }),
        // Content hashes, not bytes: a telemetry consumer can see that a call
        // produced an image without receiving the picture itself.
        AgentEvent::ToolTaskOutcome {
            id,
            outcome,
            agent_id,
        } => serde_json::json!({
            "type": "tool_task_outcome",
            "call_id": id,
            "outcome": outcome.as_str(),
            "agent_id": agent_id,
        }),
        AgentEvent::ToolImages { id, images, error } => serde_json::json!({
            "type": "tool_images",
            "call_id": id,
            "images": images,
            "error": error,
        }),
        AgentEvent::BackgroundTaskStarted {
            call_id,
            task_id,
            program,
            args,
            lifetime,
        } => serde_json::json!({
            "type": "background_task_started",
            "call_id": call_id,
            "task_id": task_id,
            "program": program,
            "args": args,
            "lifetime": lifetime,
        }),
        AgentEvent::ToolOutput { id, stream, text } => serde_json::json!({
            "type": "tool_output",
            "id": id,
            "stream": match stream {
                leveler_execution::OutputStream::Stdout => "stdout",
                leveler_execution::OutputStream::Stderr => "stderr",
            },
            "text": text,
        }),
        AgentEvent::SubAgentModelRequest { record } => serde_json::json!({
            "type": "sub_agent_model_request",
            "agent_id": record.agent_id,
            "input_tokens": record.usage.input_tokens,
            "cached_input_tokens": record.usage.cached_input_tokens,
            "output_tokens": record.usage.output_tokens,
            // A subset of `output_tokens` when the provider broke it out, and
            // null when it did not — never `0` for "it did not say".
            "reasoning_tokens": record.usage.reasoning_tokens,
            "visible_output_tokens": record.usage.visible_output_tokens(),
            "cost_usd_micros": record.cost_usd_micros,
        }),
        AgentEvent::AssistantDelta(delta) => {
            serde_json::json!({ "type": "assistant_delta", "delta": delta })
        }
        AgentEvent::ReasoningStarted => {
            serde_json::json!({ "type": "reasoning_started" })
        }
        AgentEvent::ReasoningDelta(delta) => {
            serde_json::json!({ "type": "reasoning_delta", "delta": delta })
        }
        AgentEvent::ReasoningCompleted { elapsed_ms } => {
            serde_json::json!({ "type": "reasoning_completed", "elapsed_ms": elapsed_ms })
        }
        AgentEvent::AssistantText {
            text, reasoning, ..
        } => {
            serde_json::json!({
                "type": "assistant_text",
                "text": text,
                "reasoning": reasoning,
            })
        }
        // The runtime's delivery decision: the exact text it accepted as this
        // turn's answer. Recorded in the JSONL evidence so a resumed or
        // recovered delivery can be told apart from a regenerated one.
        AgentEvent::DeliveryCommitted {
            text,
            stop,
            model_steps,
            modified_files,
            transcript_ordinal,
            ..
        } => serde_json::json!({
            "type": "delivery_committed",
            "text": text,
            "stop": stop,
            "model_steps": model_steps,
            "modified_files": modified_files,
            "transcript_ordinal": transcript_ordinal,
        }),
        // Durable local audit evidence for the turn's rule selection. Not a
        // transcript entry; emitted so a JSONL consumer can join it to the
        // turn without reading the local event store.
        AgentEvent::RuleDelivery { audit } => serde_json::json!({
            "type": "rule_delivery",
            "audit": audit,
        }),
        // What the turn's message selected and whether each package loaded.
        // Body-free by construction: names, provenance, sizes, stable codes.
        AgentEvent::SkillDelivery { audit } => serde_json::json!({
            "type": "skill_delivery",
            "audit": audit,
        }),
        AgentEvent::ToolCall {
            id,
            name,
            arguments,
            ..
        } => {
            serde_json::json!({ "type": "tool_call", "id": id, "tool": name, "arguments": arguments })
        }
        AgentEvent::ToolResult {
            id,
            name,
            is_error,
            preview,
            exit_code,
            stop,
            execution_status,
            ..
        } => serde_json::json!({
            "type": "tool_result", "id": id, "tool": name, "is_error": is_error, "preview": preview,
            // The command outcome and the execution outcome, stated by the layer
            // that ran the process. `is_error` is the model-visible signal and
            // also covers a non-zero exit and a rejected mutation; these fields
            // are what let telemetry tell "the tool could not run" from "the
            // command ran and reported failure". Null for non-command tools.
            "exit_code": exit_code,
            "stop": stop,
            "execution_status": execution_status,
        }),
        AgentEvent::ToolOutcomeUnknown { id, name, preview } => serde_json::json!({
            // No `is_error`: the outcome was never observed. A consumer that
            // counted `tool_result` failures must not see this as one.
            "type": "tool_outcome_unknown", "id": id, "tool": name, "preview": preview,
        }),
        AgentEvent::WorkspaceSnapshot { call_id, snapshot } => serde_json::json!({
            "type": "workspace_snapshot", "call_id": call_id, "snapshot": snapshot,
        }),
        AgentEvent::RuntimeInjection {
            kind,
            role,
            model_step,
            forces_continuation,
        } => serde_json::json!({
            "type": "runtime_injection", "kind": kind, "role": role,
            "model_step": model_step, "forces_continuation": forces_continuation,
        }),
        AgentEvent::Finished(text) => serde_json::json!({ "type": "finished", "text": text }),
        AgentEvent::Usage {
            input_tokens,
            output_tokens,
            cached_input_tokens,
            reasoning_tokens,
        } => serde_json::json!({
            "type": "usage",
            "input_tokens": input_tokens,
            "output_tokens": output_tokens,
            "cached_input_tokens": cached_input_tokens,
            // Null means the provider reported no breakdown, not that it
            // reported zero.
            "reasoning_tokens": reasoning_tokens,
        }),
        AgentEvent::Compacted { from, to } => serde_json::json!({
            "type": "compacted", "from": from, "to": to,
        }),
        AgentEvent::ContextCompaction { ledger } => serde_json::json!({
            "type": "context_compaction", "ledger": ledger,
        }),
        AgentEvent::ContextSnapshot { messages, .. } => serde_json::json!({
            "type": "context_snapshot", "messages": messages,
        }),
        AgentEvent::PlanUpdated { steps, .. } => serde_json::json!({
            "type": "plan_updated", "steps": steps,
        }),
        AgentEvent::SubAgentStarted {
            id,
            nickname,
            role,
            task,
            profile_id,
            profile_role,
            read_only,
            spec: _,
        } => serde_json::json!({
            "type": "sub_agent_started",
            "id": id, "nickname": nickname, "role": role, "task": task,
            "profile_id": profile_id,
            "profile_role": profile_role,
            "read_only": read_only,
        }),
        AgentEvent::SubAgentProgress {
            id,
            active,
            input_tokens,
            output_tokens,
            cached_input_tokens,
        } => serde_json::json!({
            "type": "sub_agent_progress",
            "id": id,
            "active": active,
            "input_tokens": input_tokens,
            "output_tokens": output_tokens,
            "cached_input_tokens": cached_input_tokens,
        }),
        AgentEvent::SubAgentFinished {
            id,
            nickname,
            ok,
            summary,
            contribution,
            outcome,
            stop,
            limit,
        } => serde_json::json!({
            "type": "sub_agent_finished",
            "id": id, "nickname": nickname, "ok": ok, "summary": summary,
            // Machine-readable contribution, so eval collectors read counts
            // instead of parsing prose. Null for children that never reported
            // and for logs written before contribution tracing.
            "contribution": contribution,
            // The typed terminal: null only for rows written before it was
            // recorded.
            "outcome": outcome,
            "stop": stop,
            // Which bound fired when `stop` is budget; null otherwise.
            "limit": limit,
        }),
        AgentEvent::SubAgentActivity {
            id,
            phase,
            tool,
            preview,
            is_error,
        } => serde_json::json!({
            "type": "sub_agent_activity",
            "id": id,
            "phase": phase,
            "tool": tool,
            "preview": preview,
            "is_error": is_error,
        }),
        AgentEvent::GoalIntercepted { kind, detail } => serde_json::json!({
            "type": "goal_intercepted", "kind": kind, "detail": detail,
        }),
        AgentEvent::DelegationStage { action, detail } => serde_json::json!({
            "type": "delegation_stage", "action": action, "detail": detail,
        }),
        AgentEvent::EvidenceLedgerUpdated { ledger } => serde_json::json!({
            "type": "evidence_ledger_updated",
            "mutations": ledger.mutations.len(),
            "intercepts": ledger.intercepts.len(),
        }),
        AgentEvent::RegisteredCheckStarted { .. } => serde_json::Value::Null,
        AgentEvent::CommandExecutionVersions { .. } => serde_json::Value::Null,
        AgentEvent::ProgressUpdated { ledger } => serde_json::json!({
            "type": "progress_updated",
            "closing": ledger.closing,
            "no_progress_streak": ledger.no_progress_streak,
        }),
        AgentEvent::AdvisoryStarted { kind } => serde_json::json!({
            "type": "advisory_started", "kind": kind.as_key(),
        }),
        AgentEvent::CommandProgress { label, elapsed_ms } => serde_json::json!({
            "type": "command_progress", "label": label, "elapsed_ms": elapsed_ms,
        }),
        AgentEvent::FinalizationStarted => serde_json::json!({
            "type": "finalization_started",
        }),
        AgentEvent::FinalizationPhaseStarted { phase } => serde_json::json!({
            "type": "finalization_phase_started", "phase": phase,
        }),
        AgentEvent::FinalizationPhaseFinished { phase, elapsed_ms } => serde_json::json!({
            "type": "finalization_phase_finished", "phase": phase, "elapsed_ms": elapsed_ms,
        }),
    }
}

pub(crate) fn emit_jsonl(value: serde_json::Value) {
    crate::output::line(format_args!("{value}"));
}

#[cfg(test)]
mod jsonl_tests {
    use super::*;

    #[test]
    fn resumed_text_renders_the_committed_reply_instead_of_the_local_suffix() {
        let mut renderer = TextMessage::default();
        let mut printed = Vec::new();
        let mut emit = |event| {
            if let AgentEvent::AssistantText { text, .. } = event {
                printed.push(text);
            }
        };
        for event in [
            AgentEvent::RuntimeInjection {
                kind: "length_continuation".into(),
                role: "user".into(),
                model_step: 1,
                forces_continuation: true,
            },
            AgentEvent::AssistantText {
                text: "RIGHT".into(),
                reasoning: vec![],
            },
            AgentEvent::Finished("LEFT/RIGHT".into()),
            AgentEvent::FinalizationStarted,
            AgentEvent::DeliveryCommitted {
                text: "LEFT/RIGHT".into(),
                stop: leveler_lifecycle::StopReason::Answered,
                model_steps: 1,
                modified_files: vec![],
                transcript_ordinal: Some(3),
                verification: None,
            },
        ] {
            renderer.accept(event, &mut emit);
        }
        renderer.drain(&mut emit);
        assert_eq!(printed, ["LEFT/RIGHT"]);
    }

    #[test]
    fn delivery_fact_crosses_the_headless_bridge_with_exact_jsonl_fields() {
        let event =
            leveler_app::engine_event_to_agent(leveler_engine::EngineEvent::DeliveryCommitted {
                text: "Verified answer".into(),
                stop: leveler_lifecycle::StopReason::Completed,
                model_steps: 3,
                modified_files: vec!["src/main.rs".into()],
                transcript_ordinal: Some(7),
                verification: None,
            })
            .expect("headless delivery event");
        let line = event_jsonl(event);
        assert_eq!(line["type"], "delivery_committed");
        assert_eq!(line["text"], "Verified answer");
        assert_eq!(line["stop"], "completed");
        assert_eq!(line["model_steps"], 3);
        assert_eq!(line["modified_files"], serde_json::json!(["src/main.rs"]));
    }

    /// Eval collectors read a child's terminal from this line. The typed
    /// reading must be on it; recovering it from `summary` is prose parsing.
    #[test]
    fn a_child_terminal_line_carries_its_typed_reading() {
        let line = event_jsonl(AgentEvent::SubAgentFinished {
            id: "a1".into(),
            nickname: "Newton".into(),
            ok: false,
            summary: "stopped".into(),
            contribution: None,
            outcome: Some(leveler_coding_workflow::ChildStatus::IncompleteNoResult),
            stop: Some(leveler_lifecycle::ChildStop::Lost),
            limit: None,
        });
        assert_eq!(line["outcome"], "incomplete_no_result");
        assert_eq!(line["stop"], "lost");
    }

    /// C2: the JSONL stream is the benchmark's telemetry. A command that ran
    /// and exited non-zero must reach it as `execution_status: completed` with
    /// its exit code, so a classifier never has to guess from the preview text.
    #[test]
    fn a_command_result_line_carries_execution_and_command_outcome() {
        let line = event_jsonl(AgentEvent::ToolResult {
            id: "c1".into(),
            name: "shell_command".into(),
            is_error: true,
            preview: "exit: 101\n--- stderr ---\ntest failed".into(),
            applied_diff: None,
            exit_code: Some(101),
            stop: None,
            execution_status: Some(leveler_execution::ToolExecutionStatus::Completed),
        });
        assert_eq!(line["tool"], "shell_command");
        assert_eq!(line["execution_status"], "completed");
        assert_eq!(line["exit_code"], 101);
        assert!(line["stop"].is_null());
    }

    /// Telemetry must not count a crash-window acknowledgement as a tool
    /// failure: the line has no `is_error` at all, only the honest unknown
    /// type. Rewriting it as `tool_result` would resurrect the old confusion.
    #[test]
    fn an_unknown_outcome_line_is_not_a_failed_tool_result() {
        let line = event_jsonl(AgentEvent::ToolOutcomeUnknown {
            id: "c9".into(),
            name: "apply_patch".into(),
            preview: leveler_engine::USER_ACKNOWLEDGED_CRASH_PREVIEW.into(),
        });
        assert_eq!(line["type"], "tool_outcome_unknown");
        assert_eq!(line["id"], "c9");
        assert_eq!(line["tool"], "apply_patch");
        assert!(line.get("is_error").is_none());
    }

    /// A timeout and a cancellation are execution failures, and the line says
    /// which one instead of leaving it to prose.
    #[test]
    fn a_non_command_result_line_reports_no_execution_status() {
        let line = event_jsonl(AgentEvent::ToolResult {
            id: "r1".into(),
            name: "read".into(),
            is_error: true,
            preview: "file not found".into(),
            applied_diff: None,
            exit_code: None,
            stop: None,
            execution_status: None,
        });
        assert!(line["execution_status"].is_null());
        assert!(line["exit_code"].is_null());
    }
}
