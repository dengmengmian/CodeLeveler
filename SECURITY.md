# Security policy

## Reporting a vulnerability

Please do not open a public issue for a suspected vulnerability.

Use GitHub's **Report a vulnerability** flow on the repository's Security tab
to send a private report. Include the affected version or commit, platform,
configuration, reproduction steps, impact, and any suggested mitigation.

If private vulnerability reporting is unavailable, contact a repository
maintainer privately through the contact information on their GitHub profile.
Do not include API keys, access tokens, private source code, or other secrets in
the initial report.

You should receive an acknowledgement within seven days. Timelines for a fix and
disclosure depend on severity, affected platforms, and whether downstream users
need time to update.

## Scope

Security-sensitive areas include:

- Workspace path and symbolic-link boundaries.
- Command permissions, sandbox capability reporting, and process-tree cleanup.
- Tool-call validation and approval handling.
- Credential redaction in logs, events, session storage, and artifacts.
- Provider and MCP transport authentication.
- Session isolation and local runtime transport.

Reports about a provider's service, an operating-system sandbox implementation,
or a third-party dependency may need to be coordinated with that upstream
project.

## Privacy and telemetry

CodeLeveler does not collect or report product telemetry or user work data to
the CodeLeveler project or a central service by default. This includes source
code, file contents, conversations, prompts, model output, command output,
environment information, usage analytics, and crash context.

This policy does not prohibit network use required by features the user
explicitly enables. Model providers, MCP servers, web search, remote execution,
and update checks may contact their configured destinations as required for
their function. Those paths must remain explicit and scoped to the data needed
for that capability; they must not become hidden telemetry channels.

Streamable HTTP MCP is one of those explicit paths. The URL, header names, and
bearer variable name come from the user's config. Header and bearer values are
read from the environment at load and are not written back to the config, the
session log, or tool-argument display. HTTPS verifies the server certificate;
there is no setting that disables that check. Redirects that would send
credentials to another origin are not followed. Tool descriptions from an MCP
server stay on that tool. They are not copied into the system prompt and they
do not change the permission profile. OAuth 2.1 is not implemented.

Any future diagnostics, crash reporting, or usage analytics must be explicit
opt-in and disableable. Credentials and secrets must never be included as
telemetry.

## In-repo configuration is inert until trusted

Three files a repository can carry are gated, because each takes effect before
any approval prompt:

- `<repo>/.leveler/hooks.yaml` — runs commands ahead of every tool call.
- `<repo>/.leveler/permissions.yaml` — an `Allow` rule here short-circuits the
  approval policy.
- `<repo>/.leveler/config.yaml` — its `mode:` can raise the default permission
  profile for a new session.

Cloning a repository is therefore not enough to make them apply. They are
ignored until you run `leveler trust` for that repository. One direction is
always safe: a project config may **tighten** its default mode (for example to
`request_approval`) without trust, because narrowing authority never widens it.
Raising the default to `full_access` needs a trust record for the exact bytes.
The skip is always visible: a notice on stderr for CLI runs, and in the TUI
both the empty-session splash and a marker on the composer border. Trust records
the SHA-256 of the exact bytes you accepted, so a later edit — by a teammate, by
`git pull`, or by the agent — drops the file back to untrusted. `leveler trust`
records the digest it displayed; a file that changes while the confirmation is
open is not trusted. `leveler trust show` reports the current state and
`leveler trust revoke` clears it.

The global `~/.leveler/hooks.yaml` and `~/.leveler/permissions.yaml` are your
own files, outside any repository, and are not gated.

## AGENTS.md is default context; other definitions are inert until trusted

`AGENTS.md` at any depth is the standard coding-agent project instruction entry
point. It is loaded by default in Auto, Restricted, and Full, with no human
trust approval: for a new project, the first creation, a content edit, a
`git pull`, a config change, a session resume, or a nested directory scope. The
current applicable bytes are read at the normal turn/context boundary.

`AGENTS.md` is project **context**, never an authorization. Its content cannot
grant shell, network, filesystem or external-path permissions; change the
permission mode; write, approve, or revoke a trust record; bypass an approval;
or make another definition trusted. Those paths are structural: default-loaded
kinds are resolved before the trust store is consulted, and neither the
permission profile nor the sandbox reads project rules. The loader still
enforces the structured-read boundary — regular file, valid UTF-8, contained
path, no symlink or path escape — and reports an unreadable or invalid file as
a diagnostic instead of turning it into authority. Existing trust records for
`AGENTS.md` remain readable and are left intact, but they are not consulted.

The remaining authority-bearing definitions are gated independently of the
executable config above. This covers `.leveler/instructions.md`,
`.leveler/rules/*.md`, skills under `.leveler/skills` and the compatible
project roots (`.codex/skills`, `.agents/skills`, `.claude/skills`), plus the
user-wide skill roots (including `~/.leveler/skills`). Custom Agent
definitions were retired: existing `.leveler/agents` and
`~/.leveler/agents` files are left on disk untouched but are no longer
discovered, trusted, admitted or executed.

The gate is content-addressed, not path-addressed. A definition is admitted only
when a human approved the exact bytes on disk:

- The approval is bound to the definition identity (project root, type, canonical
  relative path) and to the SHA-256 of its content; a skill package binds
  `SKILL.md` and its reference files to one composite digest.
- A gated definition that exists but was never approved, or whose bytes changed
  after approval, is **not** put into the model's control context. It is not
  treated as an absent rule: the next turn receives a runtime-fact diagnostic
  naming the path and the typed state (`unapproved` or `changed`).
- A missing, corrupt, or future-schema trust store fails closed. A store that
  lives inside the repository is refused entirely, because that repository's
  own sandboxed execution could rewrite it.
- Git-tracked or Git-committed status is not approval. A clone, a commit, a
  rename, a copy, a runtime restart or a resumed session does not inherit a
  trust record for different bytes.
- The human approval surfaces are `leveler trust` and the TUI's native
  `/trust` page. Both list pending definitions and approve the exact digests
  they displayed; `leveler trust show` lists the state; `leveler trust diff
  <path>` shows the approved version against the current bytes; `leveler trust
  revoke-definition <path>` removes one approval. The TUI never sends `/trust`
  to the model and never executes the CLI through a shell. The agent has no tool
  that writes a trust record, and neither a permission mode nor model text
  creates one. In every mode except FullAccess, the file tools refuse to write
  the trust-store files themselves (the store, its lock, its snapshot
  directory, and the executable-config store), even when an external-path
  resource grant is presented: a forged record is not a human decision.
- A running tool may ask the user to admit one untrusted skill's exact bytes
  (`load_skill`). The request is a typed protocol event with its own decision
  vocabulary — allow once, trust this content version, deny — never a
  permission approval. Allow-once is session-scoped and writes no record;
  trust-current re-reads the package and refuses if the digest moved before the
  write; a denial suppresses the same identity+digest for the rest of the
  session. The tool call keeps its identity and continues after the decision;
  the turn, goal and plan are not restarted.
- FullAccess adopts only what the **session creation baseline** captured, and
  only for gated rule/skill content. The baseline is taken when this process
  creates the session, before the first model call or tool execution. An
  agent-authored edit therefore never equals its baseline entry, and a session
  resumed in a new process has no credible baseline at all, so Full adopts
  nothing there without a persistent approval. `AGENTS.md` is outside this
  baseline because it is default project context. Adoption writes no store
  record, and switching back to a non-Full mode stops it immediately.
- A corrupt, future-schema, or inside-project store fails the whole
  `leveler trust` approval or revocation transaction before the separate
  executable-config store is touched. A missing store is the normal first-run
  state: it trusts nothing and the command may create it. A store path that is
  inside the checkout is refused even when the store file does not exist yet (a
  missing path is compared with the same canonical identity, not treated as
  "outside").
- A confined command that runs `leveler trust` can only write its per-command
  sandbox home; the runtime reads the host home, so such a command cannot create
  an effective approval. If the command explicitly points the CLI at the host
  home, the OS write boundary denies the store write.
- Status is re-evaluated from the store on every turn, and a turn's decisions
  are frozen into that turn's execution context. A definition created or edited
  by a command during a turn cannot become trusted authority inside a request
  that was already composed. Child agents and reviewers inherit the same frozen
  execution context; they do not re-discover definitions through a second path.

The gate controls what the harness loads as **authority**. It does not stop the
model from reading an unapproved file through an ordinary tool and being
influenced by its text; that is the general prompt-injection boundary of tool
output, not an admission of the file as a trusted definition. It also does not
change the OS write boundary: on Windows a confined shell can still create a
previously missing `AGENTS.md`, and that file will be read as project context
on the next turn. A previously missing `.leveler` tree can likewise be created,
but its definitions are not admitted without approval. The two facts are
reported separately.

**FullAccess is a grant of the user's own authority, not a definition
approval.** A FullAccess agent can write any user file, including the trust
store, by design. The session-baseline adoption above prevents Full from
promoting content the agent wrote *during the session* as authority, but it
does not make a permanent trust record unforgeable on the host: an agent with
Full shell authority can edit the store file directly. Do not run an untrusted
workspace with FullAccess and expect the trust gate to constrain the agent. The
gate's threat model is bounded execution and non-user surfaces; the application
authorization interface itself still has no model-callable approval action.

The workspace layer additionally refuses **writes** to the hooks and
permissions files, so the agent cannot grant itself hooks or standing
permissions. Reads stay allowed. `.leveler/config.yaml` stays editable through
the file tools as ordinary project configuration, but any edit invalidates its
trust record, so it cannot inherit a mode approval given to different bytes. A
confined shell command cannot write inside an existing `.leveler` tree — the
skill definitions, the rules, or the config: a definition authored that way
would be loaded by a later session without the confirmation the `save_skill`
tool requires. The same boundary covers every
existing `AGENTS.md` at any depth and every existing `.leveler/instructions.md`
and `.leveler/rules/*.md`, because those are the documents a later turn loads
as authority. macOS denies the paths with Seatbelt rules even when they do not
exist yet. Linux uses the same read-only binds for existing paths, and a
`seccomp` supervisor (started only when a protected path is missing) refuses
creation syscalls that would give a protected name a new inode — including
`AGENTS.md` at any depth below a writable root. The supervisor performs allowed
operations itself and injects their descriptors into the sandbox, so a symlink
swapped in after the check cannot redirect the write. Windows labels existing
protected paths Medium after lowering the write root and additionally holds a
delete-sharing fence on every existing protected file: Mandatory Integrity
Control denies content writes, and the fence denies the `DELETE` access that
delete, rename and replace require, so a Low child in a Low workspace can no
longer delete or replace them. A protected path created after admission is
still not covered there (see the trade-offs below); if it is a definition, the
trust gate above still refuses to load it as authority.

### Runtime control IPC is not the sandbox's socket

The per-repository runtime socket serves privileged local operations (session
and permission management, MCP and scheduler management, integrated terminals,
trust-store diagnostics). A same-UID socket mode is not an authorization
decision on Unix: a process confined by the execution sandbox shares the user's
UID. The runtime therefore generates a fresh random access token on every bind,
writes it `0600` beside the `0600` socket (a socket directory the bind creates is
`0700`), and requires the token in a handshake before any request is parsed. A
peer that does not present it is refused outright; it is not downgraded to the
remote command set, because that set still includes session steering, ordinary
approvals and policy changes. The token authenticates a control-plane client,
not a person: HTTP and TCP deliveries are marked non-human and cannot resolve
human-only consent (see Approval, rules and resource boundaries).

The token is not treated as readable by the sandbox. It is a control-plane
credential, not workspace data, so the read boundary belongs to **every**
Agent-initiated command in **every** non-Full profile — including V2 Auto's
`EffectAuto`, whose write scope is `Unrestricted` and which therefore runs
under a lightweight `(allow default)` Seatbelt profile whose only extra rules
are the read and write denials for `<home>/run/sockets`,
`<home>/secrets/`, the host-authored `<home>/hooks.yaml` and
`<home>/permissions.yaml`, and the runtime-owned `<home>/state/` directory
(per-project rule files, the session database, and `schedules.db` schedule
definitions and unattended grants). A workspace-fenced
profile additionally re-allows its writable roots before the control denial, so
a home under a writable temp/workspace root cannot re-expose it. Linux
bubblewrap binds `/` writable for the same EffectAuto shape and mounts an empty
tmpfs over those directories (a control file is hidden behind a read-only
`/dev/null` bind); the server additionally refuses a peer whose mount
namespace differs from its own, closing the `/proc/<pid>/root` path escape.
File tools refuse reads of the runtime control namespace and the credential
store, and refuse writes to the definition trust store, the runtime control
namespace, the credential store and the host security configuration, even when
an external-path resource grant is presented. FullAccess keeps its documented
authority and is outside this restricted-execution threat model.

A hook file and a permission rule file are authority, not configuration data:
`pre_tool_use` hooks run with the user's authority outside the command sandbox,
and an `Allow` rule short-circuits admission. An Agent that could author either
would approve itself on the next engine build. The global files and the
per-project rule file are therefore fenced exactly like the trust store; the
guard applies to both file tools and Agent shell commands.

Direct execution is separate from the runtime connection. A TCP peer that
presents the shared daemon token can reach ordinary session operations, but it
cannot submit `RunUserShell`, `RunInteractiveShell`, `UserShellInput`,
`BackgroundUserShell` or `CancelUserShell`, and it cannot open an integrated
terminal: those require the trusted-local transport. FullAccess is direct
execution by another name (no sandbox, no approvals, and the Agent may read the
control plane), so a TCP peer also cannot create a FullAccess session or switch
an existing one to it. The runtime-retirement controls (`ShutdownWhenIdle`,
`ForceRetire`, `TryRetireIfIdle`) are owner actions: `Quit` was already
refused to a remote peer, and the retirement doors now match it. A local socket
peer still needs the token, which the agent sandbox hides as described above.

The user's interactive shell is the person's own process, not an Agent tool
call. The runtime owns the PTY and the session ownership lock; the attached
client only forwards the person's key bytes and renders the child's terminal
bytes. Those input bytes are written to the live PTY exactly once: they are
never journaled, replayed, logged, or written to the session database. Terminal
output is transient and never persisted; the durable start/terminal rows record
the command, cwd, exit status and duration, with an empty output tail. A
password typed at an echo-off prompt is therefore absent from the ordinary
session store, provider requests, memory and logs by construction, not by
keyword detection. The client keeps raw mode for the duration so Ctrl+C is the
byte 0x03 delivered to the child rather than a signal to the TUI. This
capability is trusted-local only, and a second session cannot address another
execution's input channel. Transient terminal bytes travel on the session event
stream, so a client subscribed to that session receives them, exactly as it
already receives ordinary user-shell output; echo-off input is not among them,
because the terminal never echoes it. The same-UID non-sandbox boundary above
still applies: a process outside the Agent sandbox can read the control token.

In Auto and Restricted, an agent requesting `kill_task` for a live user
terminal needs a trusted local interactive decision for that one call.
Session ownership, standing rules, stored grants and automatic reviewers
cannot provide this consent. The host binds the approval to the terminal's
owner, task and process instance, then checks the binding again before
signalling it. A write reservation remains in force until settlement.
If a PTY-capable Execution Host cannot verify that binding, scoped agent
control fails closed. Users can still close their own terminals directly.
FullAccess retains unrestricted task control.

The Desktop composer uses the same direct-execution path. A plain `!command`
runs without a PTY and shows its real output and exit status; a command that
needs a terminal binds to the runtime-owned PTY in the existing integrated
terminal. Both are zero-model operations. Only the client that started an
interactive execution attaches to it; another client subscribed to the session
receives the durable start/terminal facts, not the terminal bytes. On a runtime
restart, a foreground execution without a terminal fact is projected `unknown`
and is never re-run. On macOS, a non-PTY user command is accompanied by a
runtime-owned orphan guard: if the runtime is SIGKILLed, the guard closes the
child's process group instead of leaving it reparented to launchd. The guard
carries no environment and sends no signal when the command ends normally.

The token is not a promise against an unconfined same-user process: such a
process has the user's own file authority. It is a boundary against the
sandboxed agent and against a confusing socket path. This build has no
per-process read fence on Windows, so the same-user boundary remains open
there and direct-execution isolation is not claimed for Windows. Host openers
that leave the sandbox (`open`, `osascript`) are approval-gated dangerous
actions, not silent paths; user-configured hooks and MCP servers are the user's
own code and run with the user's authority.

When `<home>/run/sockets` cannot fit `sun_path`, the endpoint moves to the
deterministic short root `/tmp/leveler-<home-hash>/`. That path is predictable
and lives in a shared world-writable temp directory, so the name is never
trust. The binder and every client verify that the root is a real directory
(not a symlink), owned by the current user, with no group or other permission
bits; a pre-existing root that fails the check is refused rather than adopted
or re-permissioned, and no token or socket is written through it. Ephemeral
home cleanup removes the short root only when it is a private directory owned
by the same user.

### Skill packages are content-bound

A skill's approval binds `SKILL.md` and every file under its `references/`
tree with one composite SHA-256 over sorted package-relative names and bytes.
Editing, adding, deleting, renaming or replacing any reference invalidates the
approval, exactly like a `SKILL.md` edit. References must be regular UTF-8
files: a symlink inside `references/` makes the package invalid rather than
letting the approved manifest name bytes that can change behind the digest.

`load_skill` and explicit skill invocations verify the package digest and
deliver the procedure and a reference manifest. During that turn, `read`
can page a listed reference using the exact package version delivered to the
model. The host rechecks current approval and serves only bytes from the
verified package. If the package changed, the read identifies the requested
reference and fails. Ordinary path reads of `SKILL.md` and unbound references
remain restricted, and recursive search drops those paths from its results.

`scripts/` and other bundled files are ordinary tool resources, not approved
instruction content. Approving a skill does not authorize executing its
scripts, and an edited script does not inherit skill trust. The renderer states
that boundary explicitly.

Existing skill approvals made before the package digest are not silently
reused: the first run after upgrade reports the skill as `changed`, and the user
re-approves the exact package once. A reference tree larger than 32 KiB fails
closed instead of being truncated or returned unverified.

**Windows missing-path creation remains a known OS limitation.** Property B
(the admission gate above) is the release contract on every platform. Windows
still lacks a name-based creation filter for an unprivileged token, so a
confined shell can physically create a previously missing `AGENTS.md` or
`.leveler` tree. A new `AGENTS.md` is loaded as project context on the next
turn; a new `.leveler` definition is created but not admitted. The two facts are
reported separately and the OS limitation is not claimed fixed. Existing
protected objects remain write/delete/rename-fenced.

## Permission contracts and tiers

A session records the permission contract it was created under. The three UI
tiers keep their names; their meaning depends on that contract.

| Tier | V1 (legacy) | V2 |
| --- | --- | --- |
| Restricted (`request_approval`) | legacy RequestApproval: network and destructive/privileged actions ask, and destructive/privileged tools are refused | the previous Auto policy: ordinary work runs and the workspace write fence stays |
| Auto (`assisted`) | legacy Auto: workspace write fence; dangerous commands, MCP, foreign writes, private network and credentials ask | effect-based: no workspace write fence; asks only for a directly identifiable irreversible effect in this call, plus the independent credential, private-network, ownership, rule and trust boundaries |
| Full (`full_access`) | no CodeLeveler approval or sandbox; an explicit `--deny-network` still applies | unchanged |

A new session with no project mode uses V2. A project config that declares a
mode but predates V2 — no `permission_contract`, or a legacy `plan` /
`workspace_write` mode — stays V1; a config that declares no mode at all leaves
the new-session default in place. An untrusted config may tighten the default
but never widen it. `/permission-contract v2` in the TUI or
`--permission-contract v2` adopts V2 without changing the tier. A restored
session keeps its recorded contract; a missing field reads as V1, never V2.

EffectAuto asks for a directly identifiable irreversible effect: a real
filesystem deletion, Git history or working-tree loss, disk or persistent-data
destruction, a host shutdown or reboot, and an MCP tool whose typed annotation
declares `destructiveHint`. A visible destructive action whose target cannot be
resolved asks and names the object; scripts, builds and unknown programs are not
traced, and "unknown" is not treated as "dangerous". A destructive MCP approval
binds to the exact argument vector and never becomes a durable always rule.

## Approval, rules and resource boundaries

An approval decides whether a call may run; it does not silently widen the
resource boundary the call was admitted under.

- A standing `Allow` rule and an automated reviewer remove the question. They
  keep the profile's write and network scopes.
- Consent to the exact call executes the action the person saw. That can lift
  the workspace write fence for the approved effect, including a foreign-path
  conflict the prompt named; it never clears an explicit `--deny-network`.
- For an MCP proxy tool (`mcp__<server>__<tool>`), "this turn" covers that
  configured tool for the rest of the turn, including calls with different
  arguments. The server is already a trust boundary chosen by configuration,
  and the grant is in-memory on the turn: it neither persists nor covers a
  different MCP tool. Every other tool keeps the exact-call meaning.
- The exception is a tool whose typed MCP annotation declares
  `destructiveHint: true`. Its approval binds to the exact argument vector the
  person saw: a repeat of that call is covered for the turn, a different target
  asks again, and no durable "always" rule is offered or persisted. A tool
  name alone never generalizes an irreversible MCP authorization.
- A delegated child's unclaimed or out-of-scope mutation and a delegated MCP
  call are refusals returned to the model, not questions for the user. The
  child claims its own scope with `claim_write_scope` or reports what the
  parent must run; approval is not the ownership authority.
- When the call itself is a network request (a network-class tool or an MCP
  tool), the approval prompt carries that destination decision; the sandbox
  then enforces what the prompt granted. Ordinary commands under a profile
  that restricts the network run without it, even after approval.
- `Loopback` is enforced as loopback by seatbelt (macOS). Backends that cannot
  express a loopback-only boundary deny all network rather than widening to the
  Internet.
- An approval id is one-time and the pending request is removed before the
  decision is delivered; a replayed or older id is refused. A decision names
  the session that owns the waiter, and the runtime refuses a cross-session
  answer even when the request id is known. The runtime also validates that
  the decision is among the request's offered answers. Cancelled, settled or
  post-restart requests are refused rather than reactivated.
- A clarification answer is bound the same way: the live waiter's session is
  the authority, and a mismatched envelope or command session is refused
  without settling the question.
- Human-only consent (`save_skill`/`delete_skill` and persisted unattended
  schedule grants) offers only once-or-deny and is accepted only from a
  trusted local interactive surface: the in-process UI or the
  token-authenticated local Unix socket. The transport assigns that source; it
  is never a client-reported field. The HTTP API and loopback TCP use a service
  token, which is a control-plane credential, not a person: they may answer
  non-human approvals for sessions in scope but cannot answer human-only
  consent, even with a valid request id and session. There is no per-device
  human attestation yet; a future paired-device model must add one rather than
  treating a token as consent.
- A persisted unattended schedule grant (`leveler schedule add/update
  --grant-unattended` or `grant`) is a human-only boundary under every
  non-Full profile, including the effect-oriented Auto. The approval is
  classified from the parsed command (`boundary.unattended_authorization`),
  cannot be satisfied by a standing allow rule, resource grant, or unattended
  `AutoApprove`, and is refused when no person is attached. Unattended
  approval is attached around one delivery window only and restored to
  interactive on every exit; a reused session whose permission mode, contract
  or model no longer matches the persisted grant is blocked before delivery.
  Auto-approval never expands permissions: `request_permissions` and command
  `escalate` are denied under `AutoApprove`.

## Credential custody

A credential the user hands to CodeLeveler is captured only by an explicit
decision (the TUI review, `/secret`, or the Desktop review), except in a
clarification answer: that surface has no review, so the runtime captures every
detected value and the model receives only a reference. The host writes a value
only to a dotenv file the user's own message named, within the workspace,
through the ordinary atomic editor; an out-of-scope target or field is refused
in every permission mode, including Full. In Auto and Restricted a tracked
(non-ignored) repository target additionally requires the user's own naming.
The host can also generate a fresh credential (`secret_generate`) that the
model never sees, write it to an owner-only file under `~/.leveler/secrets/`,
and hand the user its path. A refused submission restores the raw draft to the
live composer; display masks are never recallable history and are refused as
input. A clarification answer whose delivery failed reopens the same draft
(text, picks and pictures), and a retry keeps its command id. Captures a
definite refusal created are revoked synchronously; the vault's TTL sweep is
only the fallback for an outcome no participant could decide, because an
unknown outcome must not destroy a credential a running turn may be using. The
value stays out of the provider request and the ordinary session stores. The
authorized `.env` and generated file are plaintext on disk by design. The
complete contract, channel matrix and honest limits are in
[docs/SECRET-BROKER.md](docs/SECRET-BROKER.md).

## Media attachments and picture history

The content-addressed media store (`<state>/media`) separates integrity from
authorization:

- A sha256 proves the bytes; it does not grant access. A session may use an
  object because it imported it (including an unsubmitted draft) or because its
  durable transcript already contains it. A hash learned from another session
  is not an authorization source. Transcript evidence comes from typed
  image parts and the host's folded picture section. Tool arguments, arbitrary
  JSON fields and the broader set of garbage collection candidates never
  establish ownership.
- `FetchSessionAttachment` verifies the requested session and content hash.
  Clients must not retry this request as a hash-only read on an older server.
  The legacy `FetchAttachment` operation is a local management read for the
  host and authenticated OS-local clients that already have the user's file
  authority. It is unavailable to models and to TCP clients, including
  authenticated loopback peers.
- The daemon scans retained media in batches while it owns the workspace,
  before starting recovery continuations or publishing readiness. An
  incomplete, timed-out or unreadable reference scan skips deletion.
- A picture folded out of the active context remains in the session's durable
  history. `view_image` resolves a listed content ref only after finding that
  ref in the owning session's transcript, a harness-authored carry row, or the
  admitted attachment index. A user-authored message cannot forge a carry ref.
- An admitted picture stays owned across a destructive `/compact`; an
  unsubmitted draft expires with the media grace window. Media objects are
  owner-only on disk.
- `view_image`'s `ref` and `list` modes are the session-scoped interface above.
  Its `path`/`paths` mode is the ordinary workspace-file read path and follows
  the permission model, not the media ownership table: a session that can read
  the file can pass a path to an object under `<state>/media`. That is the
  same-OS-user boundary below, not a second authorization path for refs or for
  submitting attachments.
- This is session-level logical isolation. It does not defend against another
  process with the same OS user's file-read authority.

### Browser profiles and page automation

Browser automation runs only through the built-in candidate/CDP/WebDriver path. Managed browser environments live under `<home>/browser/` with owner markers, private directory/file permissions (0700/0600), and a real OS exclusive profile lock; the lock is the occupancy authority, not a lock file's existence. A persistent profile is exclusive across CLI processes, Desktop and Agent sessions; a conflicting owner gets `ProfileBusy` and existing browsers are left running. Agents receive only Host-issued environment ids and cannot pass arbitrary profile paths. Legacy project profiles stay in their original directory and are referenced only through explicit opt-in; removing configuration never deletes browser data, while explicit managed-data deletion requires confirmation and never follows symlinks or touches unknown directories. User browser profiles/cookies/passwords are never copied or modified. Model-visible page content is marked as untrusted external data, and effectful actions report pre-dispatch `not_sent` versus post-dispatch `unknown`; unknown non-idempotent page effects are never replayed automatically.

## Known trade-offs (by design)

These are deliberate boundaries, documented so they are not mistaken for
oversights. Reports that only restate them will be closed as known.

- **Shell reads are not sandbox-confined for ordinary agent work.** The file
  tools refuse sensitive paths (`.env`, `.ssh`, `.aws`, key material). The
  `command` tool's shell guard also refuses literal credential-bearing paths
  outside Full access, but a quoted or obfuscated path — and any command under
  Full access — can still read what the OS sandbox allows, and its output
  reaches the model. The ordinary sandbox confines *writes* and network, not
  reads. Two seats are deliberately narrower: a **read-only role**
  (Explorer / Reviewer / Investigator / a custom `read_only` agent) runs
  `command` under a read allowlist — its task root (the workspace, or a
  materialized review snapshot), the host's toolchain/system roots and the
  private scratch/cache — enforced by Seatbelt (macOS), a mount namespace
  (Linux) or an AppContainer (Windows); a **fixed-revision review** also
  replaces the workspace with a self-contained snapshot, so the live worktree
  and sibling objects are not readable. The read seat pins Git's global config
  to an empty config because a global config file can carry an inline
  credential; the repository-local config stays readable. The
  runtime control namespace is the one deliberate exception for every confined
  command: Seatbelt/bwrap hide `<home>/run/sockets`, and the access token is
  never readable from a confined command. Keep secrets out of workspaces you
  point an agent at, or run with a stricter OS sandbox profile.
- **`leveler-tools` alone is not a security boundary.** Dangerous-command
  classification and approval prompts live in the executor layer
  (`leveler-execution` / `leveler-agent`). Embedding the tool registry without
  that layer means no `rm -rf` / `sudo` gate — only the OS sandbox applies.
- **Hardlink aliases defeat a path-based write fence.** The OS fences confine
  *paths*, not inodes. On macOS the sandbox refuses to create a hardlink to a
  file outside the workspace, but an alias that already exists (created before
  confinement, by a Full session, or by the user) can be written through and
  changes the outside inode. Linux and Windows behavior is not verified on a
  real host. The file tools reject hardlink aliases; the shell path model does
  not claim inode identity. Do not place hostile pre-existing links in a
  workspace you point an agent at.
- **Desktop automation is not network-confined.** `computer_act` drives the
  user's applications outside the process sandbox, so `--deny-network` cannot
  bound an app it launches. The action still needs per-call approval in
  restricted modes; this is a product boundary, not a shell/HTTP path.
- **Tool output artifacts are bounded and redacted, not encrypted.** Large
  tool results are stored under the state directory's `artifacts/` as
  content-addressed files; secret values are redacted before writing and the
  directory is swept to a 512 MiB quota (oldest first). A swept artifact is
  reported as unavailable rather than silently replaced. A local process that
  can read the state directory can read retained non-secret output.
- **Policy files created after admission are covered on macOS and Linux, not
  on Windows.** `AGENTS.md`, `.git` and `.leveler/skills` stay write-denied
  for a confined shell while the workspace is writable; retired `.leveler/agents`
  files are inert user data and no longer part of the execution boundary. On
  macOS the profile denies any `AGENTS.md` at any depth (case-insensitively)
  through a path regex. On Linux `bwrap` can only bind an existing destination,
  so a missing protected path is fenced by `leveler-linux-confine`: a
  `seccomp` user-notification supervisor resolves every creation syscall
  (`openat`, `mkdirat`, `mknodat`, `symlinkat`, `linkat`, `renameat*`) and
  denies a protected destination; allowed operations are performed by the
  supervisor with the destination's parent pinned and the final component
  opened with `O_NOFOLLOW`, and the resulting descriptor is injected with
  `SECCOMP_IOCTL_NOTIF_ADDFD`. This keeps the workspace untouched (no
  placeholder files) and preserves ordinary writes. If the kernel or process
  inspectors cannot support the fence, the confined command is refused rather
  than run unfenced. `io_uring` submission is disabled inside the fence because
  it would bypass syscall filtering. On Windows every **existing** protected
  file is labelled Medium (content writes denied), and a delete-sharing fence
  held by the trusted runtime denies delete, rename and replace. A protected
  path that does not exist yet has no object for either mechanism: NTFS has no
  name-based creation filter for an unprivileged token, so a confined shell can
  still create a new `AGENTS.md`, or a wholly missing `.leveler` tree. A new
  `AGENTS.md` becomes project context on the next turn; it still cannot grant
  execution authority. A new `.leveler` definition is not admitted, and the
  definition-writing tools and their consent remain the authority on such a
  path. The gap is tracked as an open platform limitation rather than claimed
  closed.

## Resource grants

Session- and project-scoped resource grants (exact capability + resource
identity) are listed and revoked from the CLI:

```
leveler permissions grants [--session <id>] [--json]
leveler permissions revoke-grant <id>
```

Revocation is project-scoped by handle. An already-admitted call keeps its
frozen policy; the next admission no longer matches the revoked grant.

## Supported versions

Security fixes are applied to the latest release and the default branch. Older
versions may not receive backports.
