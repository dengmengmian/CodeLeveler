# General-Purpose Agent Runtime Architecture

[中文](ARCHITECTURE.zh-CN.md) · [Documentation index](README.md)

This document is the version-controlled architecture contract for the general-purpose Agent Runtime that CodeLeveler is built on. It records the decision (ADR-0001), layer responsibilities, allowed dependency direction, the directory ownership, and the source/build/distribution strategy. The executable enforcement lives in `.leveler/architecture-boundaries.json` and `./dev arch`; the normative contributor rules live in [AGENTS.md](../AGENTS.md).

## Status and scope

- **Decision:** ADR-0001 — CodeLeveler is a production Coding Agent built on a general-purpose, domain-independent Agent Runtime; CodeLeveler is a consumer, not the Runtime's domain boundary.
- [Architecture checks](../.leveler/architecture-boundaries.json) enforce production dependencies. Independent consumption also requires a minimal source build and runtime tests.

- `leveler-context` takes summary instructions from the caller. Its default fold leaves tool arguments uninterpreted. CodeLeveler selects fresh or incremental instructions in `leveler-coding-context` and supplies file references through `ContextSummarizer::references` on resume. Window and failure rules still apply when a summary is unavailable.

R1 audit findings and the remaining-coupling register are archived under `docs/dev/general-agent-runtime-r1/` and `docs/dev/general-agent-runtime-r2/remaining-coupling-register.md`.

## Layers and dependency direction

```text
Product Host
    ↓
Domain Harness / Domain Extensions
    ↓
Runtime Public Contracts
    ↓
Generic Agent Runtime
    ↓
Pluggable Infrastructure

Optional Capabilities: registered through public contracts by a product or domain;
they are never a mandatory prerequisite of the Generic Runtime.
```

| Layer | Responsibility | Not allowed |
| --- | --- | --- |
| Product Host | Composition root, configuration and defaults, account/resource connection, lifecycle, UI/CLI/Desktop, process hosting, packaging and release, product data namespace | Pushing product semantics into Runtime contracts; duplicating Runtime state machines |
| Domain Harness / Extensions | Domain instructions and context selection/summarization policies, workflows, resource authorities, tool registration, completion/evaluation policies, domain evidence and recovery | Requiring Runtime to know the domain; embedding Coding assumptions in generic contracts |
| Runtime Public Contracts | Typed state, ports/traits, event/protocol envelopes, permission/approval contracts, extension points, error and recovery contracts | Depending on a concrete domain or product; model free-text control flow |
| Generic Agent Runtime | Agent loop, request lifecycle, mechanical task/turn state, context mechanisms, tool execution/admission mechanisms, permission expression, events, persistence/recovery, observability | Assuming Git, a coding workspace, coding tools, coding prompts, or coding delivery semantics; hardcoding providers |
| Optional Capabilities / Infrastructure | Shared model catalog, provider/storage/platform adapters, MCP, browser, computer use, optional memory/scheduler, OS helpers | Becoming a mandatory prerequisite of the core; depending on product apps/UI |
| Development / Evaluation | Test labs, build tooling, benchmarks, domain evaluation suites | Shipping as a production dependency of Runtime consumers |

### Allowed and forbidden dependency direction

- Generic Runtime crates may depend only on generic contracts and pluggable infrastructure. They **must not** reach Product Host crates (`leveler-app`, `leveler-cli`, `leveler-tui`, `leveler-runtime-host`, `leveler-server`, `leveler-update`), Coding/Domain crates (`leveler-agent`, `leveler-coding-workflow`, `leveler-project`, `leveler-vcs`, `leveler-lsp`, `leveler-definition-trust`, `leveler-foreign-session`, `leveler-coding-context`, `leveler-skills`, `leveler-tools`, `leveler-execution`), or Evaluation crates.
- Optional Capabilities (for example the shared catalog) may depend on generic Runtime/Infrastructure crates and **must not** depend on Product Host or Domain crates.
- Domain crates may depend on generic contracts and other domain crates; they may not be imported by generic crates.
- Product Hosts may compose Runtime, Optional Capabilities and Domain crates; lower layers must never depend back on them.
- The product host, scheduler and local transport each have an explicit dependency allowlist. Removed generic dependencies must stay removed.

### Authority and mechanism separation

- Runtime provides mechanisms; domains supply typed policies, resource authorities, tools, domain instructions and completion semantics; product hosts provide composition, configuration, deployment and user interaction.
- A domain owns its own goal/plan/requirement/verification/review vocabulary. Generic lifecycle types carry mechanical session/task/turn state and terminal classes; they do not interpret "tests passed", "Git is clean", or "code delivery is complete".
- Natural-language free text never drives lifecycle, scheduling, retry, stop, completion or side-effect decisions. Control decisions use typed protocols, state, events, execution results, evidence and security boundaries.
- One persistent fact has one authoritative source; compatibility layers only forward or explicitly convert between typed representations and never implement a second state machine.

### Session persistence and recovery

Standalone consumers open a private state directory with `leveler-engine-core::PersistentEngine::open`. Its `runtime.sqlite` needs no workspace, product configuration or goal tables. Each execution holds an OS file lock. Recovery checks the durable runtime identity, boot liveness and monotonically increasing epoch. After restart, use `recover` to settle interruptions and load `history` and `events` before deciding what to do next. Recovery never redispatches an earlier model or tool call.

`leveler-coding-engine` retains the `leveler_engine` library name, existing client events and `sessions.db`. Both consumers share the input WAL, ownership, request accounting, terminal transactions and recovery admission. Generic event identities and sequence numbers come from stored rows. Mechanical events decode strictly and domain data retains its namespace and version. The shared writers live in `leveler-runtime-storage`. The product applies its historical migration catalog on the same connection. Quiesce writers and back up the database and WAL together before upgrading. Restore a consistent snapshot to roll back. Older binaries may reject later migrations.

### Composition and hosting

The [standalone consumer](../consumers/sales-agent/README.md) supplies a provider-backed agent to `RuntimeBuilder::new(state_dir).build(agent, mode)`. The consumer supplies credentials, resource authority, context and completion policy through its provider and `RuntimeDomain`. Use separate private roots, credentials and grants for each product. CodeLeveler uses the same builder for process identity and boot leases. Its Coding adapter retains product events, context and completion policy.

`RuntimeHost` supports in-process calls and local Unix IPC. Protocol v1 checks the peer UID, product credential and version. Clients reconnect from a durable event cursor and retry lost replies with the original command ID and fingerprint. Unknown effects and confirmed actions missing transcript results require reconciliation. Standalone result rows and their operation links commit together. A single approval never establishes a standing grant. The product retains its own client protocol.

Optional entry points include `MemoryStorage::for_namespace` for isolated shared and local memory, `leveler_extensions::load_approved` for procedures bound to their reference bytes, and `leveler_triggers::claim_due` for leased dispatch. Procedure admission grants no tool rights. Consumers supply the SQLite tables and settle actions. The trigger tests specify the minimal tables. Expired deliveries become unknown and are never retried.

### Agent Capability Parity

Ordinary Agents and Bots MUST share the same foundational execution, model invocation, capability discovery, tool registration, Skills, MCP, permission, approval, context management, memory, session, recovery, and client interaction mechanisms. Bots extend that common architecture through domain composition: persistent identity, SOUL, responsibilities, long-running tasks, persistent Workers, automation, background lifecycle, and group collaboration. A Bot's configuration retains only its model, optional default project, and the three-tier permission mode; it never maintains separate tool, Skills, MCP, or knowledge-directory allowlists.

New general-purpose Agent capabilities MUST apply to both ordinary Agents and Bots under equivalent execution conditions by default, without duplicated Bot-specific registration, configuration, or client implementation. Every behavioral difference MUST have an explicit domain, execution-context, lifecycle, or security justification with documentation and regression coverage. Legitimate differences are limited to real constraints such as fixed Task/Worker targets, exclusion of Worker orchestration tools, read-only Workers, group delegation, Automation grants, unattended execution, and project/sandbox boundaries. Duplicated capability authorities, parallel execution paths, independent configuration systems, and unjustified Bot-specific restrictions are prohibited. Under equivalent execution conditions, ordinary Agents and Bots MUST provide consistent general-purpose capabilities, authorization semantics, and user-visible execution behavior.

Domain composition may inject identity, SOUL, responsibilities, domain tools, and execution constraints, but must not replace or bypass the shared execution path. A proposed Bot-only branch MUST first be classified as a General Agent Capability, Bot Domain Capability, Execution Context Restriction, Security Restriction, or Product-Specific Interaction, with a justification for why existing mechanisms cannot serve it. Formal regression tests and `./dev arch` maintain this invariant.

### Memory and MindSpace authority (Markdown First)

MindSpace manages long-term memory and knowledge. Regular sessions and Bots share the memory engine, tools and recall path through the product Host. The Host supplies the trusted identity, current project and permissions. The generic Runtime and Coding domain have no dependency on MindSpace. See [Long-term memory](MEMORY.md) for everyday use.

| Data | Storage and purpose | Recovery boundary |
|---|---|---|
| Memory and knowledge | Markdown in the Vault is authoritative for content. Long-term memory lives under `06-Memory/`. | Existing notes can rebuild the search index. |
| Search index | Derived from notes for search and recall. | Rebuilding it should leave notes and permissions unchanged. |
| Governance state | The state database holds access policies, deletion records and suppression fingerprints. | Copying Markdown alone cannot restore these protections. |
| Background work | Durable queues, observations, cursors and leases support batching and recovery. | Resuming work requires checking provenance, current revisions and forget records. |

#### Writing, consolidation and recovery

An explicit save makes a memory available to subsequent requests. Background extraction (Capture) batches new conversation content. It excludes facts already saved explicitly while allowing other facts from the same turn to be extracted. The model proposes relationships between facts. The Host checks scope, write access, target revision and fact references. When the target of a correction is uncertain, the new information remains a candidate.

A correction can replace one fact or supersede an entire note. Whole-note replacement involves two steps, saving the new note and updating the previous note’s status. Once complete, the previous note remains as history. Forgetting uses deletion records and fingerprints to suppress automatic relearning. Original conversations, independent knowledge documents and external backups have separate lifecycles.

Incremental consolidation (Dream) uses a cursor to process changed, automatically learned notes and preserves user-authored content. The scheduler coordinates background work, and a Space lease coordinates Hosts. At startup, the system checks for captured observations still awaiting a note and can resume previously persisted consolidation plans. Capture and Dream model requests count toward shared usage.

#### Scope and recall

The memory directory and trusted session context determine global, project, Bot or combined Bot and project scope. File properties, links and attachments cannot grant access. Application permissions govern managed tools, lists, search and recall. Operating system permissions govern external programs that read local files directly.

A small set of active user-authored memories forms a stable context prefix. Retrieval combines lexical search with an optional local multilingual embedding index fused through Reciprocal Rank Fusion (RRF), and falls back transparently to lexical search when no local model is installed or when `retrieval_mode = "lexical"` is configured. Every read and recall path enforces the caller's session scopes and active lifecycle status before returning content. A bounded summary adds relevant automatically learned memories and knowledge to the request. This material provides context and cannot grant permissions or change instructions. Compaction handles session context separately from long-term memory.

### Semantic architecture (Semantic Intelligence · Deterministic Execution)

The entire CodeLeveler repository follows a permanent separation between open-ended semantic understanding and deterministic execution, for every current and future business domain: **the model understands; the program executes reliably; the Host/Runtime/Domain holds trusted authority.**

The model owns open-ended semantic understanding, intent recognition, planning, and judgments of fact value, semantic equivalence/conflict, knowledge value and tool selection. The program owns structured contracts, trusted identity, permissions, security, state, persistence, scheduling, verification, idempotency, resource control, recoverable execution and trusted facts. Replacing model understanding with growing keyword tables, natural-language regexes, fixed semantic phrases, multilingual dictionaries, conditional branches, model-specific business logic, or keyword tables hidden in config/Prompt is prohibited; a new language or expression must not require changing production business code. Text similarity must never authoritatively overwrite, delete or merge facts: similarity retrieves candidates, the model expresses semantic relations as structured operations, and the Host validates identity, scope, version and authorization before applying them. Authorization and denial decisions (including captured-secret use scope and project cleanup safety) must come from structured declarations, host-written markers or explicit consent, never from keyword or negation word lists over natural-language messages. Reuse the existing main-Agent reasoning, tool calls, Capture extraction and Dream consolidation; do not add a fixed classification model call per message or a separate semantic router Agent.

Valid deterministic rules remain mandatory: protocol parsing, explicit commands, Schema/type validation, permissions and approvals, credential/security detection, path safety, Markdown/frontmatter parsing, standard date/numeric computation, digests, stable IDs, transactions/CAS/locks/leases, resource limits, scheduling, Provider protocol adaptation, structured errors, execution evidence and provably identical-operation handling. Model prose never authorizes permissions, approval, persistence success or task completion. Test: if a new phrasing or language requires editing production source to understand the same intent, the implementation has an architectural defect. Agents and clients project structured domain state; they never infer business state by parsing natural-language model output.

### Tool admission and execution evidence

Bind a `SecureToolHost` to an ActiveTurn, a trusted `ToolAuthority` and an approval port. See the [Sales consumer](../consumers/sales-agent/tests/real_secure_sales.rs). The host registers trusted implementations. Tool descriptions and extension metadata confer no authority. Resource contract v1 resolves canonical identity, action, access and generation. Reserve Read for reads safe to allow unattended. The host checks resources and definitions again after approval. The authority checks generation at access. Full skips prompts, Assisted asks for writes and RequestApproval asks every time. Coding retains Permission V2, MCP, role restrictions and sandbox enforcement and pins the admitted registry.

Both paths share `OperationScope`. A command ID within a session binds the caller, authorization source, ownership generation, arguments and resource fingerprint. Provider IDs are scoped to a round. Use an explicit stable command ID when deduplicating across restarts. Preparation precedes generic approval. Dispatch time records consumption of the authorization. Execution alone cannot attest to a business effect. Reconcile unknown results externally before any retry. User command receipts and Goal evidence retain their original responsibilities.

## Directory ownership

Entries omit the common `leveler-` prefix. The directory `domains/coding/leveler-engine` contains package `leveler-coding-engine`, library `leveler_engine`. Coding owns `leveler-eval` because the CLI uses it for failure attribution at runtime. `leveler-coding-core` provides build identity, home paths, Git helpers and task identifiers to Coding and product packages. The shared runtime uses the generic `leveler-core` foundation.

| Directory | Children | Responsibility |
| --- | --- | --- |
| `runtime/` | core, lifecycle, model, agent-core, engine-core, context, runtime-storage, protocol, provider | Execution, provider adapters, persistence and host protocol |
| `capabilities/` | extensions, triggers, memory, mindspace, model-catalog, browser, cua, media, win-confine, linux-confine, win-local-ipc | Optional capabilities and platform infrastructure |
| `domains/coding/` | coding-context, coding-workflow, coding-grants, agent, engine, tools, execution, project, definition-trust, skills, lsp, vcs, foreign-session, storage, coding-core, native, os-helper, eval | Coding adapters, authorities, product data compatibility and specialized host services |
| `products/codeleveler/` | app, cli, client-protocol, runtime-host, server, tui, update, schedule, local-transport | Product composition, client protocol, Server Mode HTTP/SSE host, scheduling and local transport |
| `products/leveler-computer-use/` | leveler-computer-use | Local CLI and stdio MCP host for the native capability and pinned Driver SDK. Ships independently and in CLI and Desktop packages. It has no Runtime dependency |
| `products/codeleveler/` | desktop | Desktop client |
| `products/codeleveler/packages/` | conversation-presentation | Conversation display rules for Desktop, tested against the same fixtures as the TUI |
| `tools/` | test-support, xtask | Development and test support |
| `consumers/` | sales-agent, generic-lifecycle | Independent consumption tests |

`capabilities/leveler-mindspace` is the unified MindSpace memory and knowledge core crate (internal memory engine, MKP V1 objects, Obsidian-compatible Vault reconciliation and consistency, revisions/proposals/forget, scoped SQL queries, fenced scope leases, CJK lexical and optional local hybrid search, and graph projection). The generic Runtime and Coding Domain never depend on it. The product CLI exposes explicit local diagnostics through `leveler mindspace` over the same store and commit authority. MindSpace is enabled by default; when `[mindspace]` is omitted or unconfigured, the first real memory write initializes the default Space (`~/Documents/leveler-mindspace`, state under the Leveler home), while explicit `enabled = true` without a valid binding stays fail-closed and `enabled = false` keeps memory off. Reading status never initializes anything (see Memory and MindSpace authority).

The reusable host protocol and driver live in `runtime/leveler-engine-core`. The standalone process in `consumers/sales-agent` supplies domain tools and configuration. The product process `leveler-runtime-host` serves CodeLeveler clients. `products/codeleveler/leveler-server` is the Server Mode product host: it adds an independent HTTP REST + SSE adapter, scoped Bearer authentication, a command allowlist and deployment policy, an exclusive home lock and a drain-first lifecycle above the existing `Application`, `InProcessRuntimeClient`, `prepare_daemon`, local Unix-socket ownership and client protocol. It does not duplicate the runtime, agent loop or state machines and introduces no cluster control plane, worker registry or external datastore. See [Server Mode](SERVER_MODE.md). Follow the [standalone build](../consumers/sales-agent/README.md) to verify versions, lockfile and minimal sources outside this repository. Source distributions preserve workspace inheritance and relative dependency paths. Registry publication requires compatible internal packages to be available first.

Computer Use has one authoritative engine: the pinned, vendored Cua Driver SDK. `capabilities/leveler-cua` owns the typed Leveler contract (element references, `capture_id`, admission, outcome honesty), and `products/leveler-computer-use` owns the standalone CLI/stdio host; neither may reimplement platform observation, input, screenshot or window operations already provided by that engine. The general Runtime never depends on Computer Use crates.

Browser automation keeps candidate, profile, instance, session and tab/ref ownership in the `leveler-browser` capability, not in the general Runtime. The capability owns execution ownership (an Agent/browser session scope gets its own temporary instance and profile by default; a persistent environment is exclusive through a real OS profile lock) and structured side-effect outcomes. The product Host owns profile configuration (`<home>/browser/profiles.toml`), Desktop/CLI management and HTTP projection; a Host that needs to release a delegated child's browser scope supplies a typed cleanup hook instead of importing browser types into Runtime or Agent crates. Browser profiles are never a persistent in-process browser service, and unknown external page effects are never replayed automatically.

When Leveler Companion.app is installed on macOS, the CodeLeveler host launches its Driver worker over private, inherited stdio. The worker's AppKit main thread renders the cursor and presents connection controls. Typed observations, references and task admission stay with the caller. After the worker exits, a new observation can establish a replacement without replaying an uncertain action.

`configs/` remains the repository-local config bundle location (for developers' per-repo `configs/{providers,models}` overrides). The canonical shipped model/provider presets now live with their owner in `capabilities/leveler-model-catalog/assets/{models,providers}` and are embedded from there. `configs/example.yaml` remains reference documentation.

## Source organization, dependency distribution, and deployment

These are three independent decisions (R1 `distribution-and-versioning.md`):

1. **Source organization:** continue in the single Rust workspace with hard dependency boundaries and real standalone consumers. Do not split repositories or publish public crates before a real second consumer, stable contracts, independent CI and versioning policy exist. One source of truth is shared; no copying or forking Runtime code for product integration.
2. **Dependency distribution:** long-term two reusable forms under the same implementation:
   - **Rust Library:** a consumer depends on versioned Runtime crates (Cargo) and compiles/links them; product builds may share compatible Cargo caches. After updating a statically linked Runtime the product must be rebuilt and released. End users never install Rust or CodeLeveler. Public contracts are separated from internal implementation with an incremental compatibility/versioning policy.
   - **Runtime Host:** an independent process built from the same Runtime library with a typed protocol. Products may ship the Host; compatible protocols allow UI/Host independent upgrades. It must never become a second Runtime implementation, and products do not share a process or database by default.
3. **Deployment:** CodeLeveler keeps its independent build, install and release. Its Product Host continues to compose the Coding Domain and Runtime; users' installation method does not change in R2. No stable dynamic ABI, shared system service or cross-repo publishing pipeline is introduced to replace normal Cargo compilation.

### Embedding and host support

- Library embedding and standalone Host both use the same authoritative Runtime implementation and public contracts.
- External consumers must not require a full CodeLeveler installation, its CLI/TUI/Desktop binaries, its `~/.leveler` data, or its product database. They bring their own Domain Harness, tools, resource authorities, policies, persistence backend/home and data namespace.
- Architecture gates check the production dependency closure (direct, transitive, build and feature-activated edges; dev dependencies excluded from production closure but source/test dependencies checked where configured) plus forbidden public symbols/modules and compile-time assets escaping their crate.
- Independence is proven by semantic ownership, dependency closure, optional feature combinations, standalone build and standalone execution — not directory names.

## Build, versioning and compatibility principles

- Toolchain is pinned by `rust-toolchain.toml` (currently 1.90.0); standalone consumer fixtures record toolchain and lockfile differences explicitly and must use the repository toolchain for formal validation.
- No repo-relative compile-time asset (`include_str!`/`include_bytes!` escaping its crate) is allowed in generic crates; tests distinguish test snapshots/fixtures from formal catalog assets.
- Persisted wire values, SQLite schema and event payloads remain compatible: legacy aliases decode to canonical values, unknown persisted values fail closed, and already-published migrations are never rewritten. Compatibility layers forward or explicitly convert with one state machine.
- Mock/scripted models are limited to tests and explicitly marked local debugging; production readiness requires real Provider and real product evidence.
- Architectural changes are checked by `./dev arch`; the standard local gate files (`docs/ARCHITECTURE*.md`, AGENTS.md, gate config and ratchet) are updated in the same change as the code.

### Execution efficiency contract

Efficiency is measured end to end: model requests, input, cached, uncached, output and
reasoning tokens, estimated cost and trusted-completion time for the same real task, with
task success, capability, verification and security held constant. A smaller single request
does not prove an efficiency gain when round trips, uncached input or failures increase.

- Every model request has an explicit business purpose and a typed call-kind attribution
  (`round`, `compaction`, `memory_capture`, ...). Idle and management paths make no model
  request; background features (memory capture/dream, idle assist) remain gated by their
  configured contract.
- Model-visible fixed input (control prefix + tool definitions) is a budget: add a tool,
  field, prompt block or guidance only with its per-request cost considered. Provider-inert
  schema noise (unvalidated titles, null defaults, redundant wrappers) and duplicated
  guidance are removed at the projection, with one schema serving validation and the model
  tool table.
- Host-known facts are projected or returned directly; models are not asked to rediscover
  state the runtime already owns. Tool results carry what the next decision needs.
- Tool success is not progress by itself, and an identical call is not automatically an
  invalid repeat. Structural progress facts (identical call and result with an unchanged
  workspace, a mutation tool that reported no file change, the same failure repeated, an
  A→B→A content oscillation) may be attached to the existing tool result: never a refusal,
  never a ban on legitimate retries or waits, no extra model request and no judge call. The
  signal is feedback, not completion authority; it is bounded and per-drive.
- Model-derived requirements (for example a `content` requirement whose text is a prose
  description rather than the literal line) are corrected through the existing
  `declare_scope` amend/replace path. User-stated requirements, Host acceptance and
  Automation grants cannot be lowered by the model; ambiguity keeps the original limit.
- Every background model call states its business value, trigger boundary and
  deduplication condition; default-visible features are not disabled to manufacture a cost
  saving.
- Compaction/summary calls never raise the session's reasoning choice: `thinking=off` stays
  non-thinking, an explicit `low` is not upgraded to `high`, and an unspecified level uses
  the compaction policy's middle cap.
- Every real inference exchange — including ownerless diagnostics such as CLI probes,
  Desktop connection tests and catalog qualification — enters the unified usage ledger
  under a typed kind; session/turn scopes exclude ownerless diagnostics. A sent request
  cancelled or timed out keeps actual usage or a pre-send input estimate (never zero),
  kept distinct from reserves and reported usage.
- Automatic memory capture is durable and idempotent at conversation boundaries: no
  unconditional per-turn extraction, no keyword or length drop of candidate observations,
  recoverable on restart or explicit flush; cross-session recall reflects only
  committed/approved memory, and an explicit forget needs a real deletion path.
- Compaction preserves key facts (goal, constraints, paths, commands, failure reasons,
  next step); net benefit accounts for compaction cost, context rebuild, re-reads and rework.
- Provider protocol differences (refusal, interruption, retry, usage mapping, model
  switch) stay typed in the Provider/Protocol layer, never in the generic loop or product
  workflows; providers are never switched automatically.
- A model-visible tool schema and its typed parser express the same admission set: optional
  fields accept `null` wherever the parser's `Option` accepts it, cross-kind fields are
  rejected, and validation failures name the failing branch/field instead of only a generic
  `oneOf` message.
- The stable prompt/tool prefix stays byte-stable across rounds and turns; per-request state
  trails the transcript. Capability/tool changes are legal prefix resets.
- Bot, Group, Worker, Automation and Subagent paths reuse the ordinary Agent execution,
  context, tool and provider machinery. Domain tools are additive, never a second registry
  or a Bot-only capability whitelist.
- Adopt an optimization only with deterministic regression gates (`./dev efficiency`) and,
  for model-visible changes, paired real-provider evidence (interleaved A/B, failures
  retained, product and external ledger reconciled). Reverting an unproven optimization is
  the expected outcome.
- Efficiency is never bought by lowering task acceptance, deleting necessary tools or checks,
  disabling verification/sandbox/approvals, lowering the user's reasoning or output ceiling,
  truncating evidence, or hiding capabilities behind a mandatory discovery round.
