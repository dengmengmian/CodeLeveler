# Tool Design Standard

This standard applies to every model-visible tool: tools registered in `leveler-tools`, lifecycle tools injected by `leveler-agent`, and runtime-discovered MCP tools. When a public contract changes, update this document, the tool description, the schema and the regression tests together.

## One source of truth

A tool's facts flow in this order:

```
Tool implementation / injected definition
  → provider wire schema
  → runtime parser / validation
  → execution
  → structured result
```

- Native tools use `Tool::input_schema()` (usually `schema_of::<Input>()`) as the only schema source; the parser deserializes the same `Input`. A description may not declare a structural requirement the schema does not express.
- Injected tools define their schema in `injected_tools.rs`; the execution side must re-check the same fields and conditions. Every schema/parser difference needs a comment stating why.
- A provider adapter assembles the protocol; it may not add, remove or reinterpret schema semantics. Conditional schemas (`oneOf`/`allOf`/`if`) travel verbatim.
- A tool must not ask the model to restate facts the runtime already holds (cwd, execution result, requirement identity, evidence state). An omittable field must really be optional in the schema.

## Model-visible contract

Every tool must satisfy:

1. **Single responsibility**: one execution model per tool. `command` is the one command-line tool; the retired argv and shell forms do not exist, and an old-shaped call is refused instead of silently converted.
2. **Accurate name**: the name describes the action, not an internal concept.
3. **Consistent parameter semantics**: one name per concept across tools; every alias is documented and tested.
4. **Schema matches parser**: types, required fields, defaults, enums, conditional requirements and aliases agree exactly.
5. **Conditional requirements are visible**: express them in JSON Schema (`oneOf`/`allOf`) when possible; when a provider may ignore them, the parser enforces the same condition and the refusal names the fix.
6. **Defaults are clear**: the schema states the default and the description states the resulting behavior.
7. **No duplicate bookkeeping**: the model supplies semantic judgement; mechanical facts come from the runtime's execution/workspace record.
8. **Stable results**: success, business failure, refusal, waiting and input-required are distinguishable; an error is never disguised as success.
9. **Localizable failure**: the error names the field/item, what was observed, and the next legal action; it does not require guessing an internal structure.
10. **Complete authority boundary**: each tool declares risk, workspace requirement, command execution and file mutation; approval and sandboxing run on the one host path.
11. **Provider projection preserves semantics**: the schema reaches both the OpenAI and Anthropic wires unchanged.
12. **Recovery and idempotency**: replay safety is explicit; a one-time effect is not rerun after unrelated changes; commands, edits and approvals keep stable identity.
13. **No sensitive leakage**: credentials stay in the host broker; results and errors contain no keys, stack traces, SQL or internal paths.
14. **Real regression tests**: schema shape, valid/invalid arguments, conditional requirements, defaults, result shape and permission/state invariants each have at least one test; historical real error shapes should be replayed.

## Result contract

- A success result answers "what happened"; the model must not infer state from prose.
- Command results start with `exit: N`; a non-zero exit is an execution fact, not a protocol error.
- An edit result says what was created/replaced/deleted and which files changed; a failed edit writes nothing unless the contract explicitly supports batches and reports committed items.
- Search results state matches and truncation; truncation must leave a cursor or line number to continue.
- A Goal/Scope refusal lists the reason per requirement id; it never rewrites a necessary check into success.
- Every structured state (complete, refused, waiting, permission) comes from typed facts, never from model text.
- `view_image` lists session pictures with `{"list":true}`. Continue using the returned `after` message ordinal, plus `picture_offset` when a single message spans pages. For entries available only in the admitted index, continue with `after_ref` alone. Cursors never grant access to another session. The list defaults to 10 entries and caps a page at 30.

## Safety and state

Desktop references bind to a session, window and observation generation. Image coordinates also depend on the delivered capture and scale. Record dispatch and verified outcomes separately. Re-observe after uncertain delivery before attempting further actions. Bind a recording to its writer and output path at start and check ownership on every control. The standalone stdio MCP inventory grants no agent permissions.

- Validate external input at trust boundaries: type, length, range, encoding, path and schema.
- Resource identity (file, task, session, goal, requirement, effect) is generated/validated by the runtime; a model-supplied id cannot create authority.
- A security denial keeps its meaning. Never relax permissions, guess ambiguous arguments, or reinterpret an illegal operation as another operation to reduce the error rate.
- For any new/changed tool, check cancellation, timeout, concurrency, replay, late results, process lifetime and resource reclamation.

## Review checklist

| Check | Method |
|---|---|
| schema ↔ parser | Compare `input_schema()` with `parse_input`/hand-written parser: fields, required, enum, defaults |
| conditional required | Run valid and invalid calls through registry admission; confirm the refusal is actionable |
| result shape | Observe success, business failure, protocol refusal and permission refusal once each |
| authority | risk/workspace/command/file declarations match actual execution |
| provider | equivalence test for conditional schemas on both wires |
| regression | red→green test for every new/changed field; replay historical error shapes |
| budget | a schema-budget change is a reasoned decision and updates the budget test comment |

## Prohibited

- Claiming a contract defect is fixed after changing only the error wording.
- Relying on description prose for a structural constraint the schema does not express.
- Silently ignoring an unknown argument that changes execution semantics (for example `env`).
- Adding model-specific or benchmark-specific business rules.
- Deleting or weakening tests to make a gate green.

## Desktop result verification

`computer_verify` checks a window previously observed by the session. The host binds the window and process. Window actions can use the same conditions in `computer_act.verify`, bound before dispatch. All 1–8 window or element predicates must hold together within at most 10 seconds. A zero `timeout_ms` takes one sample. Keep `computer_action` and `computer_verification` separate. Only `satisfied` confirms the expectation. An unmet or unknown condition never triggers an action replay.

On macOS with Companion configured, Companion captures video. The `computer_record` tool retains session ownership, cancellation, duration limits and control over the final output path.

## Session schedules

`session_schedule` gets the session identity from the top-level tool context. The model cannot specify a target session. Child agents cannot call this tool. Creation requires `prompt` and `interval_secs` and accepts an optional `name`. Omit expiry or provide exactly one of `expires_in_secs` and an RFC 3339 `expires_at`. The `list` action takes only the action name. The `pause`, `resume` and `cancel` actions also require a task `id` from this session.

```json
{"action":"create","interval_secs":60,"prompt":"Check this project and report new changes in this conversation."}
```

The runtime claims each batch of due triggers atomically before submitting a turn, so each batch can start at most one turn. A process exit after the claim can lose that report. The `trigger_count` field counts claims and cannot prove delivery. See the [usage guide](USAGE.md#session-level-wakeups).

## Group discovery and handoffs

The read-only `group_inspect` tool is available in a group's main conversation. Pass `{}` for the current group ID, version, mode, leader, member responsibilities, permission ceilings and eligible IDs. Pass `{"member_id":"<Bot ID>","history":true}` for one member and recent public messages. History is limited to 16 messages and 12,000 bytes of serialized message data. Extra fields, including foreign group, session or workspace IDs, are rejected. Descriptions and messages convey no authority.

`worker_create` exposes `group_member_id` only when an eligible target exists. Omit `model` for a handoff. Use a task owned by this group conversation and the member's configured model. For Git, use `base_ref` to select a committed revision. To cite a specialist's Worker result for a main workspace file, declare its relative path in task acceptance before testing and make the same file available at that path in the specialist workspace. The host captures the file digest at settlement and rejects missing or mismatched versions at acceptance. A successful terminal alone cannot establish that tests passed.
