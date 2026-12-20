# Server Mode deployment capability matrix (Linux container)

[中文](DEPLOYMENT_CAPABILITY_MATRIX.zh-CN.md) · [Container deployment](DEPLOYMENT.md)

Status values: **PASS** (verified in the qualified Linux container environment), **FAIL** (tested and failed), **BLOCKED_ENVIRONMENT** (required host/platform capability absent), **NOT_TESTED** (not executed this round; never counted as PASS), **UNSUPPORTED** (not provided by design), **OPTIONAL** (explicitly enabled or image variant; off by default).

Qualified environment: Ubuntu 24.04 runtime image (Linux x86_64), Debian 12 host (kernel 6.1), Docker Engine 20.10, Compose v2, host AppArmor enabled, container using the minimal custom seccomp/AppArmor profiles + `systempaths=unconfined`, non-root (10001:10001), `cap_drop ALL`, `no-new-privileges`. The optional toolchain variant adds `build-essential` and `python3`. Other kernels/distributions/hosts without AppArmor require their own verification; macOS PASS is never extrapolated.

| Capability | Status | R3 evidence / boundary |
| --- | --- | --- |
| Runtime (Server process, SQLite persistence, exclusive home lock, ready/drain lifecycle) | **PASS** | Container start/ready; graceful SIGTERM drain exits 0; SIGKILL/recreate recovery; `/healthz` and `/readyz` semantics verified |
| HTTP/SSE API (auth/scopes, idempotency/conflict, SSE snapshot/reconnect, command allowlist) | **PASS** | Real HTTP/SSE driver; A token rejected by another instance (401); cross-instance attachment 404; duplicate start on one home refused |
| Chat (multi-turn, streaming, continuation after client disconnect, reconnect snapshot) | **PASS** | Real Provider inside container; SSE disconnect/reconnect and snapshot verified |
| Goal (goal loop, completion claim, real tests) | **PASS** | Real Provider Goal task edited code and passed in-container tests |
| Plan (display/confirm) | **NOT_TESTED** | Not separately triggered in container business acceptance; not counted as PASS |
| Context Compaction | **NOT_TESTED** | Compaction not separately verified in Linux container in this round |
| Memory (cross-session memory/auto-capture/persistence) | **PASS** | Container probe triggered 2 capture model calls and `/data/memory` persistent files were created; P3 real-Provider run created `/data/memory` under the volume and it survived container recreation; observation quality not scored |
| Tools (read/write/edit/command) | **PASS** | File read/write/edit and shell commands executed in real coding tasks; `.git`/`AGENTS.md`/`.leveler` protection verified in restricted mode |
| Built-in compile/test toolchain | **OPTIONAL** | Standard image is lean and never auto-downloads; explicit toolchain variant (`build-essential` + `python3`) completed real build/test acceptance |
| MCP (stdio/Streamable HTTP tools) | **NOT_TESTED** | No real MCP session acceptance inside Linux container in this round |
| Skills (definition delivery/trust) | **NOT_TESTED** | Trust store is in persistent home; skill delivery/trust not separately verified in container this round |
| Sub-Agent / Delegation | **NOT_TESTED** | Container acceptance did not cover child agent concurrency/settlement this round |
| Permission / Approval (V2 Assisted, RequestApproval, approval allow/deny, approval during drain) | **PASS** | Restricted write fence + protected-path fence; real HTTP approval allow and deny; approval settles during drain; Full/Auto off by default |
| Linux execution isolation (bwrap, user/mount/PID namespaces, seccomp, control-path hiding, child env scrub) | **PASS** | Unprivileged bwrap works in container; PID namespace hides outer processes; secrets/sockets hidden; env has no provider credential; plaintext key refused at startup |
| Provider / Model (real Provider calls, model catalog/config) | **PASS** | Real Provider completed multi-turn coding tasks in container; `/v1/models` lists real models; key only in container env/provider header |
| Live model switching | **NOT_TESTED** | Catalog and configured model verified; live switch endpoint not separately exercised this round |
| Execution Host (command execution host, cancel, child reaping, tini PID 1) | **PASS** | Command tool and `background=true` background tasks run via Execution Host; HTTP cancel moves snapshot task state to `cancelled` and the cancelled side effect does not happen; foreground tool cancel reaches a non-running terminal state; PID 1 is tini; stop reaps processes |
| Background Task (background/PTY background) | **PASS** | Container probe: `background=true` starts concurrently via Execution Host and writes the workspace; HTTP `POST /v1/sessions/{id}/background/{task_id}/cancel` accepted (202) for both tasks, snapshot state becomes `cancelled`, and the cancelled side effect does not occur; foreground cancel covered in P3; Linux host post-fix regression verifies a launcher that exits while leaving descendants keeps the PID namespace/task running and reports the launcher exit while the group remains; PTY-backed interactive background not separately tested in container |
| Browser Use | **OPTIONAL** | Standard image ships no browser; `/v1/capabilities` truthfully reports browser unavailable; an explicit browser variant/dependency was not accepted in R3 |
| Computer Use | **UNSUPPORTED** | Model tool unsupported on Linux (`/v1/capabilities` reports `supported:false, platform unsupported (linux)`); no desktop/external CLI impersonation |
| Schedule (scheduled automation) | **OPTIONAL** | Container reports `schedule.resident_dispatch=false` and backend unsupported; Linux has no OS wakeup; unattended AutoApprove conflicts with Server policy; external scheduling over HTTP is the **PASS** path; resident in-process dispatch remains a separate future task |
| Session Recovery (SIGTERM/SIGKILL, container recreate, workspace/session restore, unknown side effects not replayed) | **PASS** | Recreate on persistent volumes retains sessions/files/Git; SIGKILL-interrupted task is not running; executed external side effect happened exactly once |
| Direct user shell / interactive terminal (`!command`/PTY) | **UNSUPPORTED** (intentionally not exposed over HTTP) | Server HTTP keeps the trusted-local boundary; local CLI/TUI/Desktop behavior unchanged; container operations may use `docker exec` (not an API capability) |
| Self-update (Updater) | **UNSUPPORTED** (disabled in containers) | Image is immutable; external orchestration replaces images; no auto-update |
| Native Actions (mail/calendar, etc.) | **UNSUPPORTED** (no Linux platform provider) | Platform limitation; not a Server container capability |
| Plaintext credential config | **PASS (refused)** | Server refuses Provider/`[web.search]` plaintext `api_key` at startup without echoing it; requires `api_key_env` + runtime env injection; local CLI/TUI compatibility unchanged |
| Multi-instance scale out/in, isolation, independent recovery | **PASS** | A/B/C parallel real tasks; D added without restarting others; B graceful scale-in; A recreated on persistent volume; cross-instance token/session/attachment negatives; shared writable workspace is a documented deployment violation and no distributed lock is provided |

> This matrix states only what was actually verified in the R3 Linux container. Unperformed checks remain NOT_TESTED/OPTIONAL/UNSUPPORTED; macOS or host-process results are not substituted. Detailed evidence and raw logs live in the internal R3 qualification record (not in the public source tree).