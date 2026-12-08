# CodeLeveler Product Quality Goals

[中文](PRODUCT_QUALITY.zh-CN.md) · [Documentation index](README.md) · [Project home](../README.md)

This document is the authoritative definition of CodeLeveler's long-term product quality goals. Implementation, configuration and command details live in their own documents. Acceptance is based on real behavior, durable facts and reproducible evidence — never on a status field, log line, test name or model claim.

## The four long-term goals

| Goal | Definition | Primary concerns |
| --- | --- | --- |
| Reliability | Execution, state, persistence and delivery match the facts under normal and abnormal conditions | Execution correctness, user intent integrity, persistence transactions, concurrency, crash recovery, security and permissions, evidence truth, provider requests and usage ledger |
| Continuity | Tasks, conversations, context, memory, tools and capabilities flow into one another without artificial breaks | Appended input, Esc promotion, Goal / Plan, compaction, resume, memory, skills, MCP, background tasks, subagents, TUI / Desktop projection |
| Autonomy | The model understands, plans, discovers capabilities, chooses tools, recovers from failures and finishes business tasks on its own | Multi-message intent, capability discovery, long-running work, completion judgment, failure recovery; the harness must not replace model decisions with keywords or fixed phrases |
| Efficiency | Reduce wasted tokens, requests, tool calls, duplicate work, context redundancy, waiting and interaction friction without lowering quality, security, context completeness or acceptance standards | Tokens, model requests, tool calls, duplicate execution, context redundancy, waiting and interaction friction; unsupported optimizations are not forced |

The four goals carry equal weight. Efficiency must never come at the cost of correctness, security, context completeness, autonomy or acceptance standards.

## Core product philosophy

CodeLeveler builds a reliable, continuous, autonomous and efficient agent harness:

- The harness amplifies the model instead of obstructing it.
- The model owns semantic understanding, reasoning, planning, capability discovery and execution decisions. The harness owns facts, identity, state, permissions, security, persistence, execution and evidence.
- The machinery may be sophisticated, but it should disappear into the agent's normal work; users and models should barely notice the harness during ordinary execution.
- Capabilities — memory, skills, MCP, Goal, Plan, background tasks, subagents, verification and review — serve one execution process, not isolated feature islands.

## Acceptance dimensions

| Goal | Minimum measurements | Evidence required |
| --- | --- | --- |
| Reliability | Business task completion, lost inputs (pictures included), duplicate delivery, runtime state errors, crash-recovery result, false completions, security / permission errors, delivery evidence completeness | Real sessions, runtime events, durable rows, actual provider requests, process-level fault injection, regression results |
| Continuity | Same-turn append success, text-plus-image append success, Esc auto-promotion success and latency, intent continuity, memory / compaction / resume continuity (attachment relation included), cross-capability transitions, unnecessary restarts, duplicate UI messages and state errors | Real TUI / Desktop screens or events, requests and transcript from the same session, post-recovery state |
| Autonomy | Real business quality, autonomous skill / memory / capability selection, autonomous recovery, user interventions, harness refusals, formal contract round-trips, execution detours | Real model requests, tool-call records, Goal / Plan records, intervention log |
| Efficiency | Wall time, input / output / cached tokens, cache hit ratio, model requests, tool calls and errors, duplicate calls, superseded requests, capability activations, peak context, model and external tool cost, idle waiting | Provider usage, model-request ledger, tool-call ledger; state the baseline, measurement method, sample size and limitations |

Metrics without trustworthy data are marked `UNKNOWN` or `N/A`. Results from different tasks, models, permissions, configurations or cache conditions must not be attributed to the harness without controlling for them.

## Compaction context fidelity

Compaction acceptance is judged by the requests the model actually received and by durable facts — never by a summary's self-description, a fold count or a status field:

- The first real user message is the task anchor. Host objective pins, fold breadcrumbs, background-task results and synthetic rows are not task anchors.
- User messages elided by a fold are carried verbatim in a bounded, deterministic carry row. The harness records their source and identity; it does not decide their importance from natural language.
- The carry stays consistent across successive folds, context rebuilds and resume. Each fold emits exactly one carry row, and messages still visible are not injected again.
- Distinct user messages that happen to share the same text are preserved by occurrence; text is not message identity.
- Capacity bounds are explicit and reproducible; eviction happens only under real overflow and keeps the newest content.
- When a summary conflicts with deterministic runtime facts, the runtime facts win. A summary cannot lift a user constraint.
- Deterministic regressions and real-model pressure evidence are reported separately; a sample that never exercised the target path does not pass that path.

## Multimodal user input

Pictures are part of a user message, not a separate special operation:

- Every reasonable input stage — idle, running, waiting for an answer, Goal / Plan, the after-turn queue and resume — offers the same text-plus-image expression. The runtime is the sole delivery authority; a client-side preview does not mean the model received the picture.
- A multimodal message is admitted, persisted, recovered and deduplicated under one message identity: text, attachment references and input origin belong to the same message. There is no state where the text was submitted while its pictures stayed in the draft.
- An image appended while a turn runs reaches that turn's next model request without cancelling the in-flight request or tools and without rebuilding the task, goal or plan. A picture answer to an agent question settles under the same clarification identity and replays after a runtime restart.
- Esc promotion, the after-turn queue, editing and withdrawal keep each message's pictures attached. A failed delivery keeps the full draft; an unknown outcome is never resolved by resending.
- Vision-capable models receive pictures per their provider protocol. A model without vision produces an explicit refusal with the draft intact; pictures are never silently dropped, the model is never switched automatically, and OCR or prose summaries never stand in for the original image.
- Compaction and resume keep a traceable attachment relation: a fold may drop image bytes but must not silently erase the fact that a message carried pictures. Folded content is not presented as current visual evidence, and resume does not replay every historical picture unconditionally. A manual `/compact` uses the same fold: the task anchor and newest round stay verbatim, and elided user messages keep their words and picture identity in the carry row.

## Completion claims and business completion

These are separate facts and must be reported separately:

| Fact | What it proves |
| --- | --- |
| Model completion claim | What the model says it did. Not evidence. |
| Goal settled | The runtime's structured goal contract was satisfied for the requirements the model declared. It does not prove the original user requirements were understood or covered. |
| Session completed | The session reached and persisted a terminal state. |
| Declared requirement verification | The checks the model declared actually passed. |
| Independent business acceptance | The original task's observable requirements were satisfied, measured outside the model's own claims and tests. |

Efficiency and completion timing are reported with an explicit evidence basis:

- **Business Completion Time (BCT)**: from the unified task start to the last trustworthy evidence that every business requirement is satisfied. A final passing test may estimate it, but is not automatically the exact BCT. Mark it `UNKNOWN` when it cannot be traced.
- **Session Completion Time (SCT)**: from the same start to the persisted structured terminal state. Report independent business acceptance next to it; `Session completed + business FAIL` is a valid pair.
- **Closeout Overhead**: `SCT - BCT`, only when both are trustworthy and cover the same task.

Acceptance-infrastructure rules:

- The task delivered to the model must be the exact original task. A summary that drops acceptance details invalidates the comparison, even when the summary looks equivalent.
- Assertions must accept any legal implementation and must not bind to a helper name, temp-file name or client-CLI invocation the user did not require.
- Check the provider request for the schema the model actually saw. Rust types or the tool registry alone do not prove the wire schema.
- A model's own tests are self-verification, not independent acceptance.
- Remaining failures attributed to model capability are recorded honestly. They are not repaired with natural-language completion checkers, leaked acceptance criteria, or weaker validation.

## Unified acceptance gates

| Gate | Scope |
| --- | --- |
| Gate 0 | Historical change inventory and unified code integration |
| Gate A | Runtime input lifecycle (multimodal input and durable attachments included) |
| Gate B | TUI / Desktop input projection (picture preview, delivery state and cross-client consistency included) |
| Gate C | Multi-message user intent |
| Gate D | Skill discovery and safety |
| Gate E | Goal / tool contract |
| Gate F | Runtime facts / steer |
| Gate G | Context / token / cost |
| Gate H | Concurrency, persistence and crash recovery |
| Gate I | macOS acceptance |
| Gate J | Windows acceptance |
| Gate K | D01–D09 real-model dogfood |
| Gate L | Full regression, security and compatibility |
| Gate M | D10 unified agent execution continuity |
| Gate N | Four-goal product acceptance |

Gate states are limited to `PASS`, `PARTIAL`, `FAIL`, `BLOCKED`, `UNVERIFIED` and `N/A`. The product may not be declared CLOSED while a required gate is incomplete. No gate may pass by weakening the acceptance standard, shrinking scope, or substituting cross-compilation for real platform execution.

## Decision rules

- **Truth first**: `Ok`, `success`, a test named `passed` or a log line saying `completed` is not evidence. Observe the target behavior itself.
- **Single source of truth**: one authoritative source for a state, lifecycle, billing value, configuration or completion fact. Do not compensate for duplicated state with synchronization logic.
- **Fix at the owning layer**: locate the root cause, then fix it where the invariant is owned. A fallback is valid only when a contract defines it or it is semantically equivalent.
- **No free-text control flow**: scheduling, tool calls, retries, pause, resume, stop, Goal completion and final delivery depend only on explicit protocols, typed state, events, execution results, verification evidence and security boundaries. Agreed command syntax and structured parsing follow their own protocols.
- **Retired capabilities are N/A**: historical branches or reports do not justify reintroducing them.
- **Evidence is bound to a build identity**: acceptance must correspond to a traceable commit and a known artifact. When source, test results and binary identity disagree, the result is unverified.

## Related documents

- Development process, authorization and verification scope: [AGENTS.md](../AGENTS.md)
- Release process and external-lab gates: [CONTRIBUTING.md](../CONTRIBUTING.md)
- Usage, capabilities and configuration: [USAGE.md](USAGE.md)
- Cross-session memory: [MEMORY.md](MEMORY.md)
- Security and permission boundaries: [SECURITY.md](../SECURITY.md)
