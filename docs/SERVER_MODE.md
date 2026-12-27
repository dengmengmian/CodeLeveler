# Server Mode contract (v1)

Status: R3 builds on R2 with the standard container image, Linux execution/security qualification and multi-instance real acceptance (details in the internal `docs/dev/server-mode-r3/` report, not tracked in Git); container and security deployment are documented in [Container deployment](DEPLOYMENT.md) and the [deployment capability matrix](DEPLOYMENT_CAPABILITY_MATRIX.md). This contract defines the public HTTP API v1, authentication/authorization, lifecycle, instance isolation and boundaries of `leveler server`. It introduces no second runtime or state machine.

## 1. Architectural position and reuse

- **Product Host layer**: `products/codeleveler/leveler-server` sits above the existing `Application`, `InProcessRuntimeClient`, `leveler-runtime-host::prepare_daemon`, local Unix-socket ownership and `leveler-client-protocol` DTOs.
- **Entry point**: the existing `leveler` binary adds the `leveler server` subcommand while `leveler serve` keeps its local Runtime Host behavior. The Execution Host is still self-spawned via `<current_exe> execution-host`.
- **Reuse, not duplication**: sessions, command receipts/idempotency/version CAS, Turn/Task/Goal/Plan, approvals and clarifications, tool/permission execution, providers, SQLite persistence, startup recovery and the Execution Host all remain owned by the existing runtime. `leveler-server` adds only HTTP/SSE adaptation, authentication/authorization, deployment policy, an exclusive home lock and a drain-first lifecycle.
- **Forbidden**: no cluster control plane, worker registry, gateway, distributed scheduler, Redis, Kafka or PostgreSQL; no duplicated agent loop or session state machine; no exposure of the loopback framed IPC; no generic command passthrough that bypasses the policy layer.
- **Small product-layer changes**: `leveler-coding-core::LevelerHome::server_lock()` (home lock path), `leveler-app::Application::assemble_for_home` (use the explicit home's `config.toml` as global config source), and `Application::startup_recovery_status()` (`/readyz` reads structured recovery state).

## 2. Startup configuration

| CLI / environment | Meaning |
| --- | --- |
| `--repo <DIR>` / global `--repo` | Single writable workspace bound to the instance; defaults to cwd; must exist and be a directory; no `--no-workspace` |
| `LEVELER_HOME` / global `--home` | **Must be explicit, absolute, non-empty**; no temp-dir fallback; created 0700 if missing; must not overlap the workspace in either direction |
| `--config-dir` / `LEVELER_CONFIG_DIR` | Config bundle directory, resolved by `Layout` |
| `--listen <ADDR>` / `LEVELER_SERVER_LISTEN` | Default `127.0.0.1:8787`; port 0 rejected; bind failure exits immediately (no retry/random port) |
| `--token-file <PATH>` / `LEVELER_SERVER_TOKEN_FILE` | Required; must live under `<LEVELER_HOME>/secrets/` |
| `--model <provider/model>` | Default model; resolution matches the CLI (explicit → project → global → first configured); explicit/default model missing a provider key fails startup; a server without models can start (agent turns fail loudly) |
| `--permission request-approval\|assisted\|full-access` | Default permission; omitted -> project default; `full-access` requires `--allow-full-access`, else startup fails |
| `--allow-full-access` | Default false; enables requests/transitions to FullAccess |
| `--auto-approve` | Default false; explicit deployment-level approval bypass (high risk, reported in capabilities) |
| `--deny-network` | Passed through to command/network tool restrictions |
| `--shutdown-grace-secs <N>` / `LEVELER_SERVER_SHUTDOWN_GRACE_SECS` | Default 25; `0` forces immediate quit |
| `--ready-file <PATH>` | Optional; after listeners are bound, atomically written 0600 JSON `{pid, listen, runtime_id, version, build, started_at}`; **never contains a token** |

### 2.1 Token file

```json
{
  "tokens": [
    {"name": "muxlayer", "scopes": ["read", "write"], "token": "<>=32 visible ASCII characters>"}
  ]
}
```

Validation (any failure aborts startup; errors never include token values):
- regular file (not a symlink), a direct child of the canonical `<LEVELER_HOME>/secrets/`; `secrets/` itself is a real directory, not a symlink;
- Unix mode exactly `0600`, owner is the current effective UID; file ≤ 1 MiB;
- valid JSON, unknown fields rejected; 1..=256 tokens; non-empty `tokens`;
- `name` non-empty after trim, ≤128 bytes, no control characters, unique;
- `token` 32..=4096 visible ASCII bytes (0x21..=0x7e), unique;
- `scopes` non-empty, only `read`, `write`, `admin`;
- optional `bot_workspace` is an existing absolute directory, e.g. `"bot_workspace": "/srv/project"`. Its canonical path at startup must match the bound workspace exactly for Bot reads and subscriptions. Existing tokens retain their original access.
- authentication compares SHA-256 digests without short-circuiting; tokens are never logged, returned or written to the ready file;
- rotation = replace the file and restart; SIGHUP is logged and ignored.

## 3. Authentication and scopes

- `GET /healthz` and `GET /readyz` are public. Every other path (including unknown `/v1/...` paths) requires `Authorization: Bearer <token>`; otherwise a uniform `401 {"error":{"code":"unauthorized"}}` is returned. Tokens are never accepted from URLs, query strings or cookies.
- Scope hierarchy `read < write < admin`; `write` implies `read`, `admin` implies both. Insufficient scope -> `403 forbidden`; deployment policy refusal -> `403 policy_denied`.

| Scope | Permits |
| --- | --- |
| `read` | session GETs and SSE, attachment downloads, models/workspace/capabilities/info. Bot reads and subscriptions additionally require a matching `bot_workspace` |
| `write` | `read` + session creation, messages/goals/resume, steer/cancel/interrupt/task cancel, approvals (`approve_once`/`approve_session`/`deny`), clarifications, definition trust (`allow_once`/`deny`), model/thinking/permission (within policy)/collaboration, plan confirm, compaction, recovery acknowledgement, rename/archive/fork/delete, checkpoint restore, cancel child/tool call/background task, attachment upload |
| `admin` | `write` + persistent approvals (`approve_always`/`approve_project`) + persistent definition trust (`trust_current_version`) + future admin management surfaces (not exposed yet) |

## 4. Deployment policy and command allowlist

- A centralized allowlist lives in `leveler-server/src/policy.rs`; every command delivered by HTTP is re-checked in the adapter, and anything not listed is denied by default.
- Not exposed: `RunUserShell`, `RunInteractiveShell`, `UserShellInput`, `BackgroundUserShell`, `CancelUserShell`, terminal, `Quit`, `ShutdownWhenIdle`, `ForceRetire`, `TryRetireIfIdle`, `SetDefaultModel`, `QueryDiagnostics`, `QuerySettings`, `QueryToolOutput`, `QueryGlobalTasks`, `ManageMcp`, `ManageSchedule`, `AddAttachment {path}`, `AddClipboardImage`, unscoped `FetchAttachment`, plaintext secret capture / `plaintext_secret_ack` in `SubmitUserInput`, `CaptureSecret`, `RevokeSecret`, `ClearConversation`, `CreateWorkspaceSelection::Managed/None`, or any generic `/v1/commands` passthrough.
- Permission modes: requesting or switching to `full_access` is allowed only with `--allow-full-access`, otherwise `403 policy_denied`. A pre-existing `full_access` session in the same home (created earlier or by a trusted local client) is also refused with `403 policy_denied` for HTTP commands while the deployment switch is off, so it cannot become a remote FullAccess path. Session creation rejects a client `approval_policy` field (strict DTO). Sessions use `AutoApprove` only when the deployment enables `--auto-approve`; otherwise `Interactive`.
- Approval decisions: the HTTP service token is not a human interactive surface. Every decision is checked against the pending approval in the snapshot before delivery: human-only consent (`requires_human_consent`, e.g. skill definition writes and unattended schedule grants) -> `403 policy_denied` for every decision; `approve_project` only if `project_available()==true`; `approve_always` only if `always_persists==true`; `approve_always`/`approve_project` also require `admin`. A fresh id with no pending approval is refused by delivery as `422 runtime_rejected`; an identical already-completed command retry stays idempotent. One-time use, session/request binding, replay/cross-session/restart refusal remain the runtime's authority.
- With no subscribers, approvals are auto-denied by the existing runtime liveness tick; clients that must answer approvals should keep the session's SSE connection open.
- Attachments accept multipart bytes only; download is content-addressed with session ownership checks. There is no host-path import or arbitrary file read endpoint.

## 5. HTTP conventions

- Business routes use `/v1`; `/healthz` and `/readyz` have no prefix. Responses carry `X-CodeLeveler-Api-Version: 1` (on `/v1`) and `X-Request-Id: srv-<hex>`.
- JSON responses use `application/json; charset=utf-8`; SSE uses `text/event-stream`; attachment downloads return raw bytes with `Content-Type`, `Content-Length`, `ETag: "<sha256>"`, `Cache-Control: private, no-store` and `X-Content-Type-Options: nosniff`.
- Request DTOs are strict: unknown fields, unknown enum values, missing required fields and malformed JSON -> `400 invalid_request`; JSON routes require `application/json` (`415 unsupported_media_type` otherwise); uploads require `multipart/form-data`.
- Every mutating request (POST/PUT/DELETE) requires exactly one `Idempotency-Key` header: 1..=128 characters of `[A-Za-z0-9._:-]`; missing/duplicate/invalid -> `400 invalid_request`.
  - `POST /v1/sessions` maps to `CreateSessionRequest.request_id = CommandId(key)`.
  - Other commands map to `CommandEnvelope { command_id, session_id, expected_version, issued_at, command }` via `deliver_protocol`.
  - Idempotency comes from runtime receipts: same key + session + payload after completion returns success without re-execution; same key with a different payload/session -> `422 runtime_rejected`; an unsettled crash window -> `409 outcome_unresolvable` and is never replayed automatically. Missing `expected_version` on a versioned command -> `428 precondition_required` without consuming the key.
  - A refusal proven to happen **before admission** (for example `POST /messages` while the session already has an active turn, or a message carrying an image the model cannot read) is authoritative: it returns the explicit 4xx error and releases the key (`receipt: failed`) so retrying the same key and payload is a fresh attempt once the condition clears. It never returns `202` first and never leaves an `outcome_unresolvable` ("was admitted") receipt. A failure after dispatch began stays conservative (`outcome_unknown` / `outcome_unresolvable`) because a partial effect cannot be ruled out.
- Versioned commands (`PUT model|thinking|permission|collaboration`, `POST rename`) require `expected_version` (the latest snapshot `last_sequence`, null as 0). Stale versions are refused by the runtime CAS and mapped to `422 runtime_rejected` with a resync message; retrying the same key and payload stays idempotent even after the version advanced.
- Limits: JSON body ≤1 MiB; `content`/`goal`/`objective`/`answer`/plan content ≤100,000 characters; attachment bytes ≤20 MiB (`leveler_media::MAX_IMAGE_BYTES`), multipart body ≤24 MiB; ≤16 attachments per message/answer; attachment name 1..=1024 UTF-8 bytes without control characters; ordinary request timeout 30 s; query wait up to 30 s (`GET /v1/sessions`).
- 200/202 mean the command was accepted/submitted, **never that execution completed**; terminal facts come from SSE events or snapshots.
- `GET /healthz` -> `200 {"status":"ok"}`.
- `GET /readyz`: `200 {"status":"ready","checks":{listening,ownership,recovery,draining},"model":{configured},"warnings":[]}` or `503 {"status":"not_ready","checks":{...},"reasons":[...],"retryable":true}`; `reasons` come only from the whitelist `starting`, `ownership_unavailable`, `startup_recovery_running`, `startup_recovery_failed`, `draining`. No paths/tokens/internal error text. `model.configured` does not determine readiness.

### 5.1 Error contract

```json
{
  "error": {"code": "session_not_found", "message": "...", "retryable": false, "details": {}},
  "request_id": "srv-..."
}
```

| HTTP | `code` | Trigger |
| --- | --- | --- |
| 400 | `invalid_request` | Invalid parameters/JSON/fields/limits/path IDs/idempotency key |
| 401 | `unauthorized` | Missing/wrong/unknown token (uniform body) |
| 403 | `forbidden` | Token lacks a scope |
| 403 | `policy_denied` | Policy refusal of FullAccess/AutoApprove/persistent approvals/persistent trust/admin actions, or approval availability rules |
| 404 | `session_not_found` / `attachment_not_found` / `not_found` | Unknown session / unowned or missing attachment (uniform) / unknown route or hidden capability |
| 405 | `method_not_allowed` | Unsupported method |
| 409 | `steer_conflict` / `ownership_conflict` / `recovery_required` / `outcome_unresolvable` | Typed runtime errors |
| 413 | `payload_too_large` | Body/field/attachment exceeds limits |
| 415 | `unsupported_media_type` | Unsupported Content-Type |
| 422 | `workspace_mismatch` | Create-session workspace differs from the bound root |
| 422 | `runtime_rejected` | Runtime/client runtime-level refusal (unconfigured model, version/idempotency conflict, missing pending approval, no live waiter, ...); message is path-redacted and bounded |
| 428 | `precondition_required` | Versioned command missing `expected_version` |
| 429 | `at_capacity` | SSE connection cap (64) reached |
| 500 | `internal_error` | Unexpected adapter/runtime error; no stack, SQL, internal path or raw error text; only `request_id` |
| 503 | `draining` / `outcome_unknown` | New work refused while draining / runtime outcome unknown |
| 504 | `query_timeout` | Query wait or request processing timeout |

Known home/workspace/config/state absolute paths in messages are replaced with placeholders; runtime text containing SQL/SQLite/panic noise is replaced by a generic notice. Paths, bodies, Authorization headers and tokens are never logged.

## 6. Endpoints

### 6.1 Discovery

| Method/path | Scope | Meaning |
| --- | --- | --- |
| `GET /healthz` | public | Event loop liveness |
| `GET /readyz` | public | Readiness and drain state |
| `GET /v1/info` | read | `api_version`, `server {listen,started_at,draining}`, `runtime` (`RuntimeInfo`), `limits`; no token/home/state paths |
| `GET /v1/capabilities` | read | Host-observed features/policy and protocol; `full_access_allowed`/`auto_approve` reflect deployment flags; `features.browser` reuses the shared Browser capability fact used by turn composition (backward-compatible `available`/`product`/`reason` plus additive `installed`, `supported_candidate`, `default_available`, `default_candidate`, `default_reason`, `tool_available`, `candidates`, `live`, `live_connected`, `live_product`, `live_candidate`, `live_capabilities`); `available` is `tool_available` (supported candidate or live session), while a failing default selection is reported separately in `default_available`/`default_reason`; reasons are redacted; computer_use from platform support; schedule reports real backend and `resident_dispatch=false` |
| `GET /v1/models` | read | `{models:[{id,provider,model_id,context_window,vision}], default}`; no keys/headers/paths |
| `GET /v1/workspace` | read | `{root,exists,is_repo,branch,config_fingerprint}`; read-only |

### 6.2 Sessions and events

| Method/path | Scope | Mapping and result |
| --- | --- | --- |
| `POST /v1/sessions` | write | Identified creation; body `{goal, model?, mode?, collaboration?, permission_contract?, workspace?}`; `approval_policy` rejected as unknown; workspace omitted/`"default"`/`{"path":"<bound canonical root>"}` else `422 workspace_mismatch`; `201 SessionBootstrap`; identical key+payload returns the same session |
| `GET /v1/sessions` | read | `RequestSessionList`; `{sessions: UiSessionSummary[]}` including archived; wait timeout `504 query_timeout` |
| `GET /v1/sessions/{id}` | read | `snapshot(id)` as `UiSessionSnapshot` (without `preview_path`/`source_path`); unknown `404 session_not_found` |
| `GET /v1/sessions/{id}/events` | read | SSE (section 7); unknown session returns `404 session_not_found` as JSON before the stream |
| `POST /v1/sessions/{id}/messages` | write | `SubmitMessage {content, attachments?}`; `202` ack only after durable admission. While the session has an active turn: `422 runtime_rejected` ("already has an active turn") — use `/turns/steer` to append to the running turn, or wait and retry; nothing is stored or silently dropped |
| `POST /v1/sessions/{id}/goals` | write | `RunGoal {objective, attachments?, require_new_turn?}`; `202` |
| `POST /v1/sessions/{id}/resume` | write | `ResumeTask {content}`; `202` |
| `POST /v1/sessions/{id}/turns/steer` | write | `SteerCurrentTurn {content, attachments?, message_id?}`; `202` |
| `POST /v1/sessions/{id}/turns/cancel` | write | `CancelCurrentTurn`; `202` (no body) |
| `POST /v1/sessions/{id}/turns/interrupt` | write | `InterruptCurrentTurn {start_next?=true}` (empty body allowed); `202` |
| `POST /v1/sessions/{id}/tasks/cancel` | write | `CancelTask`; `202` (no body; existing dual durability caveat applies, ACK is not termination) |
| `POST /v1/sessions/{id}/approvals/{approval_id}/decision` | write (admin for persistent) | `ApprovalDecision {decision}`; `202` |
| `POST /v1/sessions/{id}/clarifications/{clarification_id}/answer` | write | `AnswerClarification {answer, attachments?}`; empty answer without attachments is an explicit skip; `202` |
| `POST /v1/sessions/{id}/definition-trust/{request_id}/decision` | write (admin for `trust_current_version`) | `DefinitionTrustDecision {decision}`; `202` |
| `PUT /v1/sessions/{id}/model` | write | `SelectModel {model, expected_version}`; unconfigured model `422 runtime_rejected`; `200` ack |
| `PUT /v1/sessions/{id}/thinking` | write | `SetThinkingLevel {level: "auto\|off\|minimal\|low\|medium\|high\|max"\|null, expected_version}`; missing/unknown level or unknown fields `400`; `200` ack |
| `PUT /v1/sessions/{id}/permission` | write | `SetPermissionProfile {mode, contract?="v1"\|"v2", expected_version}`; FullAccess governed by policy; `200` ack |
| `PUT /v1/sessions/{id}/collaboration` | write | `SetProductAxes {collaboration: chat|plan|goal, expected_version}` with adapter-filled `work_profile="single"`; `200` ack |
| `POST /v1/sessions/{id}/plan/confirm` | write | `ConfirmPlan {content}`; `202` |
| `POST /v1/sessions/{id}/recovery/acknowledge` | write | `AcknowledgeCrashWindow`; `202` |
| `POST /v1/sessions/{id}/attachments` | write | multipart `name` + `file`; `201 AttachmentRef` (local paths removed), or `202` command ack on timeout/lag/closed (never faked success); duplicate key returns cached `201` |
| `GET /v1/sessions/{id}/attachments/{sha256}` | read | `fetch_session_attachment`; 64 lowercase hex required (`400` otherwise); unauthorized/missing uniformly `404 attachment_not_found` |

### 6.3 Optional control endpoints implemented

| Method/path | Scope | Command |
| --- | --- | --- |
| `POST /v1/sessions/{id}/context/compact` | write | `CompactContext` |
| `POST /v1/sessions/{id}/rename` | write | `RenameSession {name, expected_version}` (`200` ack) |
| `POST /v1/sessions/{id}/archive` / `unarchive` / `fork` | write | matching commands |
| `DELETE /v1/sessions/{id}` | write | `DeleteSession` |
| `POST /v1/sessions/{id}/checkpoints/{checkpoint_id}/restore` | write | `RestoreCheckpoint` |
| `POST /v1/sessions/{id}/children/{child_id}/cancel` | write | `CancelChild` |
| `POST /v1/sessions/{id}/tool-calls/{call_id}/cancel` | write | `CancelToolCall` |
| `POST /v1/sessions/{id}/background/{task_id}/cancel` | write | `CancelBackgroundTask` |

### 6.4 Not exposed

History/context/usage/budget/observability queries, `ManageSteer` queue editing endpoints, Reviews, Agent/Skill/Memory discovery and management, schedule/MCP/settings/diagnostics admin, direct shell/terminal, process lifecycle control, global tasks/raw tool output and arbitrary ClientCommand passthrough are not exposed over HTTP. They may be added later under the compatibility rules.

### 6.5 Read-only Bot queries and subscriptions

Set `bot_workspace` on an individual token with at least `read` scope. Check `features.bot_read` and `features.bot_events_sse` in `GET /v1/capabilities` for the authenticated token. A missing or mismatched grant returns `403`. Unknown and out-of-scope resources both return `404`. Headers, client-provided source claims and query parameters cannot confer authority.

| GET path | Response |
| --- | --- |
| `/v1/bots`, `/v1/bots/{bot_id}` | `{bots,has_more}` or `{bot}`, including lifecycle, config and SOUL versions |
| `/v1/bots/{bot_id}/{collection}`, `/v1/bots/{bot_id}/{collection}/{id}` | `collection` is one of `tasks`, `workers`, `automations`, `runs`. Lists use the plural key and `has_more`. Single items use the singular key, e.g. `{task}` |
| `/v1/bots/{bot_id}/events` | SSE starts each connection with a `snapshot` of `bot`, the first page of each child collection and per-collection `has_more`. Changes send a fresh full snapshot |

Use persistent IDs. Lists return up to 100 records ordered by update time and ID descending. Request the next page with `?offset=100`. Tasks explicitly bound to another workspace and workers in external user-selected directories are excluded. Responses contain status metadata and sanitized labels. SOUL text, prompts, paths, execution results, approvals and session IDs are excluded. Subscriptions share the session SSE connection limit. On lag and every 15 seconds the server rechecks the authorized projection, sending data only on change. If the resource leaves scope or a read fails the stream closes. Reconnect to obtain a fresh snapshot.

Bot creation, changes, triggering, grants and human consent are local operations. See `leveler bot --help` or use a trusted local client. These reads create no write receipts and perform no CAS updates. Existing session writes still follow section 5.

For the default listener, use the authorized token in the shell variable `TOKEN` and set `BOT_ID` to an ID returned by the first request.

```sh
printf 'Authorization: Bearer %s\n' "$TOKEN" | curl -fsS -H @- http://127.0.0.1:8787/v1/bots
printf 'Authorization: Bearer %s\n' "$TOKEN" | curl -fsSN -H @- "http://127.0.0.1:8787/v1/bots/$BOT_ID/events"
```

## 7. SSE contract

- Connect: `GET /v1/sessions/{id}/events` with `Authorization: Bearer <token>`; pre-stream errors use JSON (401/403/404).
- Order: `subscribe_session(id)` first (holds the broadcast receiver), then `snapshot(id)`. On success: `200 text/event-stream; charset=utf-8`, `Cache-Control: no-cache`, `Connection: keep-alive`, `X-Accel-Buffering: no`.
- First frame `event: snapshot`, `id: 1`, data is the `UiSessionSnapshot` JSON (without `preview_path`/`source_path`); `last_sequence` is the durable anchor.
- Subsequent `event: runtime_event` frames carry native `RuntimeEvent` JSON (`type` tag; local path fields removed); `id` is a per-connection monotonic sequence, not a cross-connection cursor.
- `: keepalive` comment every 15 s; no total SSE timeout.
- Slow consumer `Lagged`: emit `event: resync_required` (`{"reason":"lagged","skipped":N,"last_sequence":...}`) and close; `Closed` closes. Never drop events silently or block the runtime.
- Connection cap 64 (over cap `429 at_capacity`). Closing/dropping a connection only drops its receiver; it never cancels turns or background work. Reconnect yields a fresh authoritative snapshot; `Last-Event-ID` is not used to replay transient events.
- With no subscribers, approvals auto-deny at the runtime liveness tick; clarifications stay pending and can be answered by session and resumed after restart through owed continuation.
- During draining, new SSE connections and reads remain allowed; the final shutdown closes all streams.

## 8. Lifecycle

1. Resolve/validate config (explicit home, workspace ownership, token file, listen address, policy flags).
2. Acquire exclusive home lock (`<home>/run/server.lock`, flock; failure exits naming the existing instance).
3. `Application::assemble_for_home` (global config from the explicit home's `config.toml`); resolve optional default model with provider-key preflight; resolve default mode/contract bounded by deployment policy (project FullAccess without the switch falls back to Assisted with a warning).
4. Build `InProcessRuntimeClient` (process-shutdown token + `LocalWaiters`; `auto_approve` only from the deployment switch); start config watcher, capability refresh and config bridge.
5. `prepare_daemon`: bind per-workspace Unix socket (single-daemon ownership lock), get runtime_id, open DB/engine, `reap_after_restart(EndedBoots)` + `finish_reaped_sessions` (conflicts logged, never replayed), media sweep, async `spawn_startup_recovery(true)`.
6. Bind HTTP listener (fail fast; releases the lock); mark listening; write the ready file (0600, atomic rename, no token); start HTTP and Unix services and existing maintenance (tool artifact sweep, memory capture recovery).
7. No idle eviction is started; lifecycle is driven only by signals/process errors. SIGHUP is logged and ignored.

**Drain (SIGTERM/SIGINT)**:
1. Set `draining=true`; `/readyz` immediately 503 (`reasons:["draining"]`).
2. Deliver `ShutdownWhenIdle { reason: RestartRequested }`; the runtime stops admitting new work and cancels the process-shutdown token when main turns and runtime-owned background blockers reach zero.
3. HTTP admission during drain: all GET/SSE reconnects, approval decisions, clarification answers, definition-trust decisions, cancellations/interrupts, task cancels and recovery acknowledgements stay allowed; session creation, messages/goals/resume, steer, plan confirm, settings PUT and attachment upload return `503 draining`. HTTP policy never blocks necessary interaction with draining work.
4. Drained within grace: cancel the server shutdown token (close SSE, stop accepting, wait for in-flight requests up to 5 s), `finish_daemon_retirement()` settles `OwnBoot` without cancelling/killing work, ask the Execution Host to retire (≤5 s), exit 0.
5. Grace expired or drain start failed: log a warning, send `Quit` (`finish_shutdown(true)`: cancel owned active turns, settle terminals, stop runtime background tasks), stop listeners, ask the Execution Host to retire, exit 1. The next boot settles under existing `reap_after_restart`/startup recovery; unknown external side effects are never replayed and crash windows require explicit `POST /recovery/acknowledge`.

## 9. Instance isolation and deployment constraints

- One instance = one `LEVELER_HOME` + one writable workspace root + one listen address + one token set.
- The new home lock rejects a second Server on the same home even with a different workspace; the per-workspace Unix-socket lock continues to prevent two daemons owning one runtime source.
- **Known boundary**: file-write advisory locks live under each home's `run/locks` and do not coordinate across homes. Two different homes mounting one writable workspace are not protected by the home lock; external orchestration must ensure a writable workspace is mounted into at most one instance. Such a layout must not be claimed as isolated.
- Horizontal scaling comes from deploying more processes/containers; no cross-instance session migration, discovery, distributed locks or gateway.
- The non-Full agent sandbox masks `<home>/secrets/`, `<home>/run/sockets/` and other control paths; tokens must live in `secrets/`; provider credentials use environment variables + `api_key_env`. Server startup refuses a non-blank plaintext Provider or `[web.search]` `api_key` in `config.toml` without echoing it; local CLI/TUI config behavior is unchanged. Container deployment is documented in [Deployment](DEPLOYMENT.md).
- **Browser isolation (single tenant)**: every Agent session on a Server lazily gets its own temporary browser instance and ephemeral profile under that Server home; sessions do not share pages, tabs or cookies by default. Configured persistent environments in the same single-tenant home are exclusive through the real OS profile lock. The HTTP API exposes no profile-path management and a client cannot obtain local data by supplying a path; only Host-issued environment ids are accepted by the browser tool. Different tenants require different Server processes and `LEVELER_HOME`s. Drain/shutdown closes the instances owned by the Server; unknown page side effects from interrupted work are not replayed.
- Plaintext HTTP belongs behind a private network or a TLS-terminating ingress gateway; SSE proxies must disable response buffering.

## 10. Scheduled automation hosting (R3 conclusion: no resident dispatch in containers)

- The existing `leveler-schedule::Dispatcher` can be built in-process: `ScheduleStore::open`, `Dispatcher::new(store, Arc<dyn RuntimeConnector>)`, plus `NativeActionExecutor`, `UsageReader` and `NotificationGateway` traits. `RuntimeConnector` returns `Arc<dyn LocalRuntimeService>`, which Server Host's `InProcessRuntimeClient` already implements; Server Host also serves the local Unix socket, so the existing local `schedule serve` / dispatcher can connect to the Server as an ordinary local client.
- **Evidence that safe in-process reuse is not ready**:
  1. Production adapters `NativeExecutor`, `SessionUsage` and `DaemonConnector` are private in `leveler-cli/src/schedule_cmd.rs`, not in a shared product crate.
  2. Dispatched Agent runs create `AutoApprove` sessions under unattended grants, conflicting with the Server default that forbids process-wide AutoApprove; an authorization model must be decided rather than bypassing deployment policy through the in-process connection.
  3. Schedule definitions may name any workspace, while Server binds one workspace; an in-process connector must reject/block schedules for other workspaces or report them explicitly.
  4. Lifecycle must couple to drain (stop claiming new occurrences once draining); Linux has no OS wakeup backend (`wakeup::backend_name()=="unsupported"`), so a resident loop is required.
- R3 keeps the existing Dispatcher and does not start a resident loop in Server containers: `/v1/capabilities` reports `schedule: {backend, resident_dispatch: false}`. Reusing it safely would still require shared adapters, a workspace-bound drain-aware connector, an unattended AutoApprove authorization model, and Linux has no OS wakeup backend. External business systems trigger ordinary tasks through the HTTP API; a separate future task may revisit in-process dispatch. See the [deployment capability matrix](DEPLOYMENT_CAPABILITY_MATRIX.md).

## 11. Compatibility policy

1. `/v1` is the major version; within a major, only backward-compatible additions (endpoints, optional fields, events, error codes) are made. Removals/renames/type changes/semantic tightening require `/v2`.
2. Request DTOs strictly reject unknown fields; clients must ignore unknown response fields.
3. `RuntimeEvent` is an open union; clients must tolerate unknown events and treat snapshots as authoritative.
4. Approval/trust decision enums only grow; unknown request values return `400`; unknown response values must be handled conservatively.
5. Deprecated endpoints are marked in docs with `Deprecation`/`Sunset` headers and kept for at least one minor cycle.
6. `GET /v1/info` exposes the actual runtime `protocol` (currently 1.24); HTTP v1 is not bound to an underlying minor.

## 12. Known limitations and residual risks

- `ClientError` has no new structured version/idempotency conflict variants; those refusals map to `422 runtime_rejected` + message (no fragile text matching to fabricate precise codes).
- No built-in TLS or hot token reload (restart required); no auth-failure rate limiting (relies on token entropy and the ingress gateway); SSE cap is fixed at 64.
- Attachment MIME detection is owned by the runtime media store (content detection with the existing extension fallback); messages/answers accept only session-owned image attachments and cross-session downloads uniformly return 404.
- Server refuses plaintext Provider or `[web.search]` credentials at startup; deployments inject keys through environment variables and `api_key_env`. Local CLI/TUI behavior is unchanged.
- In-process schedule dispatch remains disabled (`resident_dispatch=false`); containerization and multi-instance behavior follow [Deployment](DEPLOYMENT.md) and the [deployment capability matrix](DEPLOYMENT_CAPABILITY_MATRIX.md); activity outside the qualified Linux container environment requires its own verification.
