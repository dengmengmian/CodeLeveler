# General-Purpose Agent Runtime Architecture

[中文](ARCHITECTURE.zh-CN.md) · [Documentation index](README.md)

This document is the version-controlled architecture contract for the general-purpose Agent Runtime that CodeLeveler is built on. It records the decision (ADR-0001), layer responsibilities, allowed dependency direction, the directory ownership and migration table, and the source/build/distribution strategy. The executable enforcement lives in `.leveler/architecture-boundaries.json` and `./dev arch`; the normative contributor rules live in [AGENTS.md](../AGENTS.md).

## Status and scope

- **Decision:** ADR-0001 — CodeLeveler is a production Coding Agent built on a general-purpose, domain-independent Agent Runtime; CodeLeveler is a consumer, not the Runtime's domain boundary.
- **Current advisory state:** the Runtime boundary is enforced incrementally. This contract describes both what is enforced today and what remains intentionally deferred. It does not claim that the full Runtime has been extracted.
- **Hard boundaries today:** the kernel (`leveler-agent-core`), model vocabulary (`leveler-model`), protocol adapters (`leveler-protocol`), provider runtime (`leveler-provider`), generic lifecycle (`leveler-lifecycle`), and optional shared catalog (`leveler-model-catalog`) are dependency-boundary checked. `leveler-storage`, `leveler-tools`, `leveler-execution`, and the Coding Harness still carry recorded couplings with exact ratchet entries.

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

- Generic Runtime crates may depend only on generic contracts and pluggable infrastructure. They **must not** reach Product Host crates (`leveler-app`, `leveler-cli`, `leveler-tui`, `leveler-runtime-host`, `leveler-update`), Coding/Domain crates (`leveler-agent`, `leveler-coding-workflow`, `leveler-project`, `leveler-vcs`, `leveler-lsp`, `leveler-definition-trust`, `leveler-foreign-session`, `leveler-coding-context`, `leveler-skills`, `leveler-tools`, `leveler-execution`), or Evaluation crates.
- Optional Capabilities (for example the shared catalog) may depend on generic Runtime/Infrastructure crates and **must not** depend on Product Host or Domain crates.
- Domain crates may depend on generic contracts and other domain crates; they may not be imported by generic crates.
- Product Hosts may compose Runtime, Optional Capabilities and Domain crates; lower layers must never depend back on them.
- Mixed crates pending extraction (`leveler-storage`, `leveler-tools`, `leveler-execution`, `leveler-memory`, `leveler-skills`, `leveler-schedule`, `leveler-local-transport`, `leveler-core` internals, `leveler-model` internals) keep their current edges only through exact ratchet entries registered in `.leveler/architecture-boundaries.json`. Ratchet entries name the source, target/actual path or symbol/file, R1 coupling ID, reason and planned closing phase. Wildcards and auto-refresh are forbidden; closed entries are listed in `closed_exceptions` and must never reappear.

### Authority and mechanism separation

- Runtime provides mechanisms; domains supply typed policies, resource authorities, tools, domain instructions and completion semantics; product hosts provide composition, configuration, deployment and user interaction.
- A domain owns its own goal/plan/requirement/verification/review vocabulary. Generic lifecycle types carry mechanical session/task/turn state and terminal classes; they do not interpret "tests passed", "Git is clean", or "code delivery is complete".
- Natural-language free text never drives lifecycle, scheduling, retry, stop, completion or side-effect decisions. Control decisions use typed protocols, state, events, execution results, evidence and security boundaries.
- One persistent fact has one authoritative source; compatibility layers only forward or explicitly convert between typed representations and never implement a second state machine.

### Session persistence and recovery

Standalone consumers open a private state directory with `leveler-engine-core::PersistentEngine::open`. Its `runtime.sqlite` needs no workspace, product configuration or goal tables. Each execution holds an OS file lock. Recovery checks the durable runtime identity, boot liveness and monotonically increasing epoch. After restart, use `recover` to settle interruptions and load `history` and `events` before deciding what to do next. Recovery never redispatches an earlier model or tool call.

`leveler-coding-engine` retains the `leveler_engine` library name, existing client events and `sessions.db`. Both consumers share the input WAL, ownership, request accounting, terminal transactions and recovery admission. Generic event identities and sequence numbers come from stored rows. Mechanical events decode strictly and domain data retains its namespace and version. Standalone builds disable the Storage `coding` feature. A separate dependency check covers standalone builds because Cargo unifies features across the product workspace.

### Tool admission and execution evidence

Bind a `SecureToolHost` to an ActiveTurn, a trusted `ToolAuthority` and an approval port. See the [Sales consumer](../consumers/sales-agent/tests/real_secure_sales.rs). The host registers trusted implementations. Tool descriptions and extension metadata confer no authority. Resource contract v1 resolves canonical identity, action, access and generation. Reserve Read for reads safe to allow unattended. The host checks resources and definitions again after approval. The authority checks generation at access. Full skips prompts, Assisted asks for writes and RequestApproval asks every time. Coding retains Permission V2, MCP, role restrictions and sandbox enforcement and pins the admitted registry.

Both paths share `OperationScope`. A command ID within a session binds the caller, authorization source, ownership generation, arguments and resource fingerprint. Provider IDs are scoped to a round. Use an explicit stable command ID when deduplicating across restarts. Preparation precedes generic approval. Dispatch time records consumption of the authorization. Execution alone cannot attest to a business effect. Reconcile unknown results externally before any retry. User command receipts and Goal evidence retain their original responsibilities.

## Directory ownership and migration table

The reference target layout is `runtime/crates/`, `capabilities/`, `domains/coding/`, `products/codeleveler/`, `apps/`, `tools/`, `configs/`, `docs/`. The current repository keeps all Rust workspace members under `crates/` while the boundary is built. Moving a crate to the reference directory without dependency/semantic isolation would add path risk without improving isolation, so migrations are staged:

| Current location | Logical owner | Target location | Independently usable now | Allowed production deps | Migration precondition / risk | Planned phase / status |
| --- | --- | --- | --- | --- | --- | --- |
| `crates/leveler-agent-core` | Generic Runtime | `runtime/crates/leveler-agent-core` | Yes (kernel boundary verified) | `leveler-model` (+ transitive `leveler-core`) | Directory move only after runtime/ workspace split decision; no behavior risk | Target path deferred; boundary gate active |
| `crates/leveler-model` | Generic Runtime contracts | `runtime/crates/leveler-model` | Yes | `leveler-core` | C-07 | Namespaced domain notices and repairs preserve the original wire tags for historical messages. Notices are advisory. Only trusted harnesses issue protocol repairs. |
| `crates/leveler-protocol` | Pluggable Infrastructure | `capabilities/protocol` or `runtime/crates` | Yes | `leveler-core`, `leveler-model` | Directory move only; keep only implemented protocol claims | Target path deferred; boundary gate active |
| `crates/leveler-provider` | Generic Runtime (pluggable provider runtime) | `runtime/crates/leveler-provider` | Yes after P1 asset/catalog extraction | `leveler-core`, `leveler-model`, `leveler-protocol` | R1 C-15: catalog/presets/official_facts and repo-relative assets must leave this crate | **P1 moved out of provider** (assets in `leveler-model-catalog`); directory path unchanged in R2 |
| `crates/leveler-model-catalog` | Optional Capability | `capabilities/model-catalog` | Yes (self-contained crate + assets) | `leveler-provider` (config types), `leveler-model`, `leveler-core`, `leveler-protocol` | Created in R2 as the single source for shared model/provider catalog data and assets; asset path updated in CLI/xtask/CI | **R2 done in `crates/`**; target directory move deferred |
| `crates/leveler-lifecycle` | Generic Runtime contracts | `runtime/crates/leveler-lifecycle` | Yes after P2 split (no internal deps) | none (internal); `serde`, `thiserror` | R1 C-04: Coding workflow types moved to `leveler-coding-workflow`; wire strings unchanged | **P2 split done**; target directory move deferred |
| `crates/leveler-coding-workflow` | Coding Domain | `domains/coding/leveler-coding-workflow` | Domain-only (not generic) | `leveler-lifecycle` | Created in R2 to physically separate AgentState/Plan/Requirement/Verification/Review/Checkpoint/ChildSpawnSpec from generic lifecycle; Engine/Storage remain coupled | **R2 done in `crates/`**; target directory move deferred |
| `crates/leveler-core` | Foundation | `runtime/crates/leveler-core` | ID / epoch | — | C-06 | Home |
| `crates/leveler-coding-grants` | Coding | `domains/coding/grants` | Coding only | serde | C-05 | Permission V2 |
| `crates/leveler-engine-core` | Generic Runtime | `runtime/crates/leveler-engine-core` | Durable sessions without a workspace | Core, Lifecycle, Model, Storage | C-01/C-02/C-26 | Standalone closure check |
| `crates/leveler-engine` | Coding adapter | `domains/coding/leveler-coding-engine` | CodeLeveler | Generic engine, Coding policy and execution ports | Legacy wire, goals and projections | Product compatibility |
| `crates/leveler-storage` | Generic Runtime (mixed) | `runtime/crates/leveler-storage` | Partial: SQLite store reused, schema mixed | `leveler-core`, `leveler-lifecycle`, `leveler-coding-workflow` ratcheted | R1 C-03/C-27: shared sessions.db and 69 migrations; requires additive split in P7 | Deferred; exact ratchet entries; close in P7 |
| `crates/leveler-context` | Generic Runtime | `runtime/crates/leveler-context` | Yes | `leveler-model` | Window budget, tool pairing, folds, attachment identity and historical markers | R3 split |
| `crates/leveler-coding-context` | Coding Domain | `domains/coding/leveler-coding-context` | Domain only | `leveler-context`, `leveler-definition-trust`, `leveler-model`, `leveler-core` | Coding summaries, working set, repository, rules and file state | Rule audit events stay in the Coding adapter |
| `crates/leveler-tools` | Generic Runtime / Coding tools (mixed) | `runtime/crates/leveler-tools` + domain tools | Partial: MCP/registry core mixed with Coding tool context | many domain crates ratcheted | R1 C-10/C-11: ToolHost admission + generic ToolContext + effect declaration; P5 | Deferred; exact ratchet entries; close in P5 |
| `crates/leveler-execution` | Pluggable Infrastructure / Coding Authority (mixed) | `capabilities/execution` + `domains/coding/authority` | Partial: process/PTY/OS sandbox reusable; Git/shell/workspace rules mixed | `leveler-core`, confine crates | R1 C-13/C-14: split generic OS authority from Coding authority; P5/P6 | Deferred; exact ratchet entries; close in P5/P6 |
| `crates/leveler-memory` | Optional Capability (mixed) | `capabilities/memory` | Partial: mechanism mixed with workspace/git scope | none internal | R1 C-19: scope/policy injection; non-coding memory attempted by other products | Deferred; P7+ candidate |
| `crates/leveler-skills` | Optional Capability (mixed) | `capabilities/skills` | Partial: parser/index mechanism; Coding roots/trust | `leveler-core`, `leveler-definition-trust` ratcheted | R1 C-20: injectable roots/trust policy | Deferred; P7+ candidate |
| `crates/leveler-schedule` | Optional Capability (mixed) | `capabilities/schedule` | Partial: trigger/occurrence engine; product actions/workspace | `client-protocol`, `local-transport`, `os-helper` ratcheted | R1 C-21: action/workspace/runtime protocol extraction | Deferred; P7+ candidate |
| `crates/leveler-local-transport` | Infrastructure (mixed) | `capabilities/local-transport` | Partial: handshake/framing; product protocol body | `client-protocol`, `lifecycle`, `win-local-ipc` ratcheted | R1 C-22: generic envelope body + product adapter | Deferred; P7+ candidate |
| `crates/leveler-browser`, `-cua`, `-media`, `-win-confine`, `-linux-confine`, `-win-local-ipc`, `-os-helper` | Optional Capabilities / Infrastructure | `capabilities/*` | Yes (platform caveats; os-helper product identity) | `leveler-core` (where applicable) | Directory move only; os-helper identity parameterization later (R1 C-23) | Target path deferred; boundary gate active |
| `crates/leveler-native` | Optional Domain Capability (mail) | `capabilities/native` or vertical domain | Domain capability | `leveler-execution`, `leveler-os-helper` | R1 C-23: keep out of core; no mail action in runtime | Deferred; not a runtime dependency |
| `crates/leveler-agent` | Coding Domain Harness | `domains/coding/agent` | No (Coding domain by design) | domain + runtime contracts (as permitted) | R1 C-11/C-22: ToolHost admission extraction in P5; Coding prompts stay here | Deferred; boundary gate active |
| `crates/leveler-definition-trust`, `-foreign-session`, `-lsp`, `-project`, `-vcs` | Coding Domain | `domains/coding/*` | Domain-only | `leveler-core` etc. | Directory move only; Coding paths/trust policy | Target path deferred |
| `crates/leveler-app` | Product Host / Composition Root | `products/codeleveler/app` | Product only | composes all | R1 C-17: generic RuntimeBuilder deferred to P7 | Deferred |
| `crates/leveler-cli`, `-tui`, `-runtime-host`, `-update`, `-client-protocol` | Product Host / Client | `products/codeleveler/*` | Product only | product composition | R1 C-16/C-17; runtime-host -> app ratcheted | Deferred; exact ratchet entry for C-17 |
| `apps/leveler-desktop` | Product Client | `apps/leveler-desktop` | Product only | CLI bridge/desktop protocol | Keep existing product build path | Unchanged |
| `crates/leveler-eval`, `-test-support`, `xtask` | Development / Evaluation | `tools/*` | Dev only | dev tools | Not production dependencies of Runtime | Target path deferred |
| `consumers/sales-agent` | Permanent standalone Consumer fixture | `consumers/sales-agent` | Yes (excluded from workspace; source/path consumer) | approved generic crates only | Real non-Coding validation; asset-free copy consumer; must not require CodeLeveler app/CLI/TUI | **R2 created** |
| `consumers/generic-lifecycle` | Permanent Generic Lifecycle Consumer fixture | `consumers/generic-lifecycle` | Yes (generic lifecycle only) | `leveler-lifecycle` | Proves lifecycle consumer production closure excludes Coding workflow/agent/product; wire compatibility regression | **R2 created** |

`configs/` remains the repository-local config bundle location (for developers' per-repo `configs/{providers,models}` overrides). The canonical shipped model/provider presets now live with their owner in `crates/leveler-model-catalog/assets/{models,providers}` and are embedded from there. `configs/example.yaml` remains reference documentation.

## Source organization, dependency distribution, and deployment

These are three independent decisions (R1 `distribution-and-versioning.md`):

1. **Source organization:** continue in the single Rust workspace with hard dependency boundaries and real standalone consumers. Do not split repositories or publish public crates before a real second consumer, stable contracts, independent CI and versioning policy exist. One source of truth is shared; no copying or forking Runtime code for product integration.
2. **Dependency distribution:** long-term two reusable forms under the same implementation:
   - **Rust Library:** a consumer depends on versioned Runtime crates (Cargo) and compiles/links them; product builds may share compatible Cargo caches. After updating a statically linked Runtime the product must be rebuilt and released. End users never install Rust or CodeLeveler. Public contracts are separated from internal implementation with an incremental compatibility/versioning policy.
   - **Runtime Host:** an independent process built from the same Runtime library with a typed protocol. Products may ship the Host; compatible protocols allow UI/Host independent upgrades. It must never become a second Runtime implementation, and products do not share a process or database by default. R2 only records this principle; a full generic Host is not implemented.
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
