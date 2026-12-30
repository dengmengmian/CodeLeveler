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

## Historical evidence recovery

Information may leave the active context, but eviction must not silently destroy the historical accessibility of user input:

- Pictures, files and other attachments keep a stable content identity and source type (an ordinary user message, a running append, an answer to the agent's question, or a tool product). A fold moves the active window; it does not delete the session's durable history.
- The model may reopen necessary historical evidence on demand through an existing, permission-checked capability. The harness neither keeps every historical picture in every request nor replays them after every compaction.
- Picture numbers are display labels; the content reference is the identity. Messages with the same text and different pictures, or the same picture in different messages, remain individually locatable.
- A reference resolves only inside its owning session. Knowing another session's sha256 is not access; re-importing the same bytes into the target session is a legitimate new import.
- Corrupt, missing or undecodable media fails explicitly. OCR, summaries, filenames or model memory never stand in for the original visual evidence.
- Pictures beyond the bounded carry capacity remain discoverable by enumerating session history or the durable attachment index; the answer is not an unbounded carry row or context window.
- A manual `/compact` removes the original message rows. The durable attachment index and the carry refs keep those pictures recoverable on demand; an admitted attachment does not lose ownership because of compaction.

## Attachment isolation

Content addressing owns integrity and deduplication, not authorization:

- Media bytes may be shared physically, but logical access has an explicit owner. A session's import fact (including a not-yet-submitted draft) and the messages that session already persisted are the only ownership sources.
- By default one session cannot reference another session's attachment by sha256 alone; cross-session reuse requires the target session to really import the same content.
- Attachments keep their ownership consistent through admission, retry, withdrawal, editing and deletion. Legitimate older attachments remain reachable.
- Unsubmitted staging follows the store's grace window: a stale draft does not pin storage forever.
- This is session-level logical isolation, not operating-system security isolation. It must not be described as defending against another process with the same OS user's file-read authority.

## Credential safety and the input lifecycle

Credential custody is first-class harness infrastructure, not a separate security workflow, and it must not be paid for with lost input or interrupted conversation:

- A security refusal never silently loses user input: text, attachments and already-captured references return to an editable state after a refusal.
- Ordinary input, mid-turn append, the Tab queue, Esc promotion, edit/withdraw, clarifications, resume and Desktop all use the same admission and recovery contract; a clarification is not a custody exception.
- Text, attachments and credential references share one message identity and are admitted, persisted and recovered together; partial delivery is not a legal outcome.
- A display mask is presentation, not the user's input: it is never a recallable history entry and is never submitted as a credential.
- A failed clarification delivery reopens the same draft (text, picks and pictures) under the same command id; a blank question would silently discard or even change the person's answer.
- Captures a definite refusal created are revoked synchronously; the vault TTL remains only for an outcome no participant could decide, because an unknown outcome must not destroy a credential a running turn may be using.
- Recovery never creates a new plaintext persistence path; cross-process recovery prefers a valid SecretRef and honestly asks for the value again when it has expired.
- A missing acknowledgement does not prove the business input was not admitted; retries are idempotent and never redeliver or rewrite an admitted input.
- The user can obtain a credential they legitimately own (including one the agent generated) through a safe channel, without disabling redaction or printing it to the transcript.
- Provider retries have an understandable state (attempt, reason, wait time) rather than a silent pause; a normal retry does not interrupt user input.
- Custody, approval and input continuity are accepted together; efficiency measurement includes the repeated input, repeated uploads and unnecessary confirmations a security mechanism induces, but BCT/SCT is never improved by weakening necessary custody.

## Recovery, state integrity and failure resilience

Recovery is Reliability and Continuity under abnormal conditions, not a separate workflow:

- The runtime is the authority for recovery facts. Crash windows, dangling calls, ownership and terminals derive from durable facts; clients only project them.
- A refusal that provably executed nothing (a recovery gate, permission, invalid input, a storage failure before admission) must not publish `Running`, advance task ownership, or leave a `dispatching` receipt.
- The recovery gate always has a real, operable exit: evidence reaches the client, `/recover` rereads the runtime when the client holds none, and an unreachable runtime reports a true reason with a retry path.
- An unconfirmed external side effect is never replayed; confirmed or stale evidence is never revived by late events or older snapshots. A partially finished parallel group keeps the finished fact and marks the rest explicitly unknown.
- Diagnosis separates environment/resource classification, retryability and commit certainty, and names the operation that was running. Read-only work may retry on evidence; a write may retry only when it is provably uncommitted and the contract allows it; an unknown write outcome is never blindly replayed.
- No reasonably recoverable fault may leave a session in a state the product itself cannot exit (permanent Running, permanent dispatching, a dead end with no entry point).

## Host-known facts, direct execution and authorization isolation

The harness owns deterministic facts; the model owns business semantics:

- **Host-Known Facts**: execution results, cwd, requirement identity, evidence state and whether an effect happened are host facts. The model is not asked to restate or recompute them. The host may project existing state, missing evidence and structured repair paths, but never rewrites the user's objective, a requirement's substantive kind or its target, and never accepts an operation that did not run.
- **Effect Preservation**: a one-time action's completion evidence is the execution fact itself. Later unrelated changes do not require it again, and an incomplete effect is not silently reclassified into an easier check.
- **First-Pass Contract Quality**: completion contracts are judged on correct acceptance, correct refusal, first-pass success, avoidable friction and recovery cost. A passing schema test does not establish efficiency or correctness.
- **User Direct Execution**: the user's own shell (`!command`, the integrated terminal) is the person's process, not an agent tool call. It has separate authorization semantics, lifecycle and credential scrubbing, and never enters model context. An interactive command runs on a runtime-owned PTY and makes zero model requests; its input and terminal bytes are not persisted, and only the execution facts are durable.
- **Zero Model Execution**: ordinary user commands, interactive terminals and system authentication make no model request. TUI and Desktop route `!command` through the direct-execution path; a plain command shows its real output and exit status, and one that needs a terminal binds to the same runtime PTY. A client must not rewrite the command into a message, tool call or natural-language plan to run it "on the user's behalf".
- **Approval Integrity**: one approval binds the request id, owning session, actual tool call, action fingerprint and a live lifecycle. It is consumed once, a cross-session answer is refused, an old approval cannot be replayed, and cancelled, settled or post-restart requests are never reactivated. Approval authority is never created by the model, a client name or descriptive text; same-UID processes outside the agent sandbox remain an explicitly disclosed threat-model boundary.
- **Recovery Integrity**: after a runtime crash or restart, a foreground execution with no terminal fact projects as `unknown`, never Running, and an unknown external side effect is never replayed. On macOS a non-PTY user command is ended by the runtime's orphan guard when the runtime is SIGKILLed; a command whose guard cannot be established does not start.
- **Authorization Isolation**: runtime connection permission is not direct-execution authorization. The runtime access token is a control-plane credential; non-Full agent commands must not read the control directory, and a TCP peer must not submit direct execution or terminal operations. A TCP peer also must not create or switch a session to FullAccess, because that is direct execution by another name, and must not retire the runtime on its own. Non-Full Agent commands and file tools must not author the global hooks or permission rules, and file tools must not read the delivered-credential store. A platform that cannot prove this fails closed; client names, `origin` and JSON fields are not authority. The residual same-UID, outside-the-agent-sandbox boundary is disclosed rather than papered over.
- **Conversation Continuity**: queued input, running appends, foreground user execution and resume keep one session identity. A user's own command does not cancel an in-flight request, rebuild a Goal or clear a Plan; when it cannot share the session, it is refused or queued explicitly instead of silently replacing the work.
- **Native Terminal Interaction**: the user can complete the real terminal interaction and authentication the OS allows. Interactive stdin, password echo-off and full-screen programs require a real PTY; command-name guessing or a non-PTY process must not stand in for it. TUI and Desktop `!command` use a runtime-owned PTY, hand the keyboard to the foreground process and restore the workbench or composer on exit; interactive input and terminal bytes are transient and never persisted, and another client sees only the execution facts.
- **Sensitive Input Protection**: interactive input never reaches the model, the ordinary session database, logs, memory or a provider request. Interactive output that cannot be classified is not automatically persisted or shared.
- **End-to-End Efficiency**: keep BCT, SCT, VCT, closeout, provider intervals, cache, direct and induced overhead. A gain without a real baseline, sample count and measurement boundary stays an estimate or `UNKNOWN`.

## Model-native red lines

The harness amplifies the model rather than replacing or restricting its judgment:

- Natural-language keywords or free text never drive task state, scheduling, retries, recovery, completion or delivery.
- No recovery agent, failure-classification agent, duplicate lifecycle state machine or duplicate fact ledger is added to solve what the existing authoritative layer can solve.
- Prompt patches, forced tool calls and architecture rewrites are not used to hide a design problem without a root cause; fix the invariant where it is owned.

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
- **Verification Confirmation Time (VCT)**: from the same start to the independent business acceptance confirming success. Independent acceptance may run after the task ends, so VCT may exceed SCT; VCT is never BCT.
- **Closeout Overhead**: `SCT - BCT`, only when both are trustworthy and cover the same task.

Efficiency attribution rules:

- Work after BCT is not automatically waste. Separate required business verification, the model's own extra verification, the normal final answer, provider latency, driver waiting and harness-induced work.
- Attribution distinguishes at least `HARNESS_DIRECT` (runtime / context / storage time), `HARNESS_INDUCED` (extra model or tool round-trips caused by harness behavior), `MODEL_REQUIRED` / `MODEL_REDUNDANT`, `TOOL_REQUIRED` / `TOOL_REDUNDANT`, `INTERFACE_FRICTION`, `PROVIDER_LATENCY` / `PROVIDER_RETRY`, `DRIVER_OVERHEAD` and `UNATTRIBUTED`.
- Parallel work reports accumulated time, real wall time and critical-path contribution separately; tool time plus provider time is not wall time.
- **Direct Harness Overhead**: time actually spent inside the harness itself (runtime, context, storage, serialization, UI projection), measured as an interval union or critical-path contribution. **Harness-Induced Overhead**: extra model requests, tool calls, verification, tokens and waiting caused by the harness interface, state contracts, error feedback, evidence requirements or execution policy. Separate necessary safety guards, necessary evidence verification, avoidable interface friction, avoidable re-verification, real product defects, model error and unattributable work. A guard refusal is not automatically waste; the residual after provider and tool time is `UNATTRIBUTED` unless directly measured, and is never all counted as direct harness overhead.
- Tool-error statistics separate schema/argument errors, security refusals, environment failures and ordinary non-zero exits. A security refusal is neither interface friction nor something to hide. **Tool Interface Quality** records, per tool, calls, errors, schema/argument error rate, first-call success rate, wrong-tool selection, evidence/state guard refusals, environment errors, real product defects, legal versus duplicate calls, and the requests, tokens and time needed to recover. Watch `declare_scope`, `update_goal`, `command`, `edit`, `read` and the file-operation tools. Eventual recovery does not prove the friction is gone.
- The model continuing to work does not by itself make the model the root cause of extra cost. Requests induced by the harness control plane, evidence rejection, context defects or tool-interface friction are `HARNESS_INDUCED`.
- Change the harness only with a reproducible causal chain. Never lower SCT by forcing the model to stop at BCT, imposing a fixed request cap, classifying completion from natural language, removing required acceptance or weakening safety checks.

Acceptance-infrastructure rules:

- The task delivered to the model must be the exact original task. A summary that drops acceptance details invalidates the comparison, even when the summary looks equivalent.
- Assertions must accept any legal implementation and must not bind to a helper name, temp-file name or client-CLI invocation the user did not require.
- Check the provider request for the schema the model actually saw. Rust types or the tool registry alone do not prove the wire schema.
- A model's own tests are self-verification, not independent acceptance.
- Remaining failures attributed to model capability are recorded honestly. They are not repaired with natural-language completion checkers, leaked acceptance criteria, or weaker validation.

## Acceptance attribution and deterministic correctness

Acceptance must distinguish three kinds of facts; one never substitutes for another:

| Kind | What is judged | Failure owner |
| --- | --- | --- |
| Deterministic Runtime / Harness correctness | Content and persistence integrity, tool-call integrity, effect preservation, recovery budget, lifecycle, Goal obligations, verification evidence and client projection | Product defect; zero tolerance, any confirmed defect blocks closure |
| Completion correctness of an existing verifiable business contract | Structured obligations such as registered requirements, file effects and verification evidence | Settling while an obligation is unmet is deterministic false completion |
| Real model generation quality | Semantics, formatting, skipped numbers or extra characters in free model output | `SEMANTIC_ANSWER_ERROR` or `MODEL_GENERATED_INVALID_ACTION`, disclosed in the original false-completion count and attributed separately |

The original strict false-completion count (Answered but independent business acceptance failed) must be preserved, together with its attribution: `RUNTIME_FALSE_COMPLETION`, `HARNESS_FALSE_COMPLETION`, `GOAL_FALSE_COMPLETION`, `EFFECT_FALSE_COMPLETION`, `SEMANTIC_ANSWER_ERROR`, `MODEL_GENERATED_INVALID_ACTION`, `PROVIDER_FAILURE`, `UNRESOLVED`. When ordinary Chat faithfully delivered the model's output and violated no registered verifiable task contract, skipped numbers, missing newlines or extra characters are model semantic quality, not an automatic Runtime false completion; deterministic product defects are likewise never blamed on model randomness. Announcing success from stale verification results, settling a Goal with unmet registered obligations, settling an incompletely delivered response as a complete delivery, or entering normal completion after user cancellation are deterministic false completions.

Real-model business quality uses a pre-registered paired study: identical model, route, Thinking and budget configuration, a fixed task set, an independent verifier, interleaved or randomized paired order, repeated live runs, pre-registered sample size, resource caps and stopping rules, and a paired-binary non-inferiority confidence interval or equivalent test. Initial non-inferiority margins are business pass rate and autonomy pass rate no worse than baseline by more than 5 percentage points, and strict semantic false-completion rate no higher than baseline by more than 3 percentage points; margins are reviewed and frozen before the experiment and never relaxed post hoc. Confirmed deterministic Runtime false completions, execution of incomplete tool calls and replay of successful effects must be 0. Every P→F transition is still disclosed and attributed; an ordinary Chat Answered status alone is not a Runtime false completion. No significant difference does not prove non-inferiority; insufficient evidence is recorded as `INCONCLUSIVE` and never forced to PASS for closure or integration. Historical failure conclusions are not rewritten by later contract revisions.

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
- Long-term memory (MindSpace Markdown): [MEMORY.md](MEMORY.md)
- Security and permission boundaries: [SECURITY.md](../SECURITY.md)
