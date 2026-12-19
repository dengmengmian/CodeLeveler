# Secret Broker

CodeLeveler can take custody of a credential the user hands over, keep the
plaintext out of the model's context and the ordinary stores, and let the host
write it to a dotenv file the user asked for. This document is the maintained
contract. The detailed design, threat model and acceptance record live in
`docs/dev/secret-broker/` (local evidence, excluded from the source tree).

## What the feature guarantees

- **The model never receives a captured value.** The user's message carries an
  opaque `[secret:sec_…]` reference; the value lives in a process-local,
  session-bound vault and is borrowed only for the duration of one host write.
- **The value is not written to the ordinary session stores.** It does not
  enter `session_messages`, turn payloads, the WAL, events, transcripts,
  drafts or tool results. The authorized `.env` is the documented exception.
- **A reference is useless outside its capture.** It is 128 random bits and is
  checked against the session, a 12-hour TTL, the revocation state and the
  process incarnation on every use. A guessed, malformed, foreign, revoked,
  expired or post-restart reference reports the same `Unavailable` answer.
- **Use is bound to what the user declared.** A reference is minted with an
  empty use scope. Every admitted message that mentions the reference adds the
  dotenv targets and fields **structurally attributable to that reference**:
  the names in its own clause, or — when the message mentions exactly one
  reference — the names elsewhere in that message. Multi-reference messages
  never take a Cartesian product: a target or field shared by several
  references, or a positive mention in no reference's clause, marks those
  references ambiguous and grants nothing. An ambiguous, unattributed
  dimension must be confirmed as an exact `(reference, target, field)` use;
  it is never guessed, in any permission mode. A dimension the message never
  mentioned at all is a different case: the model may choose it; Auto and
  Restricted ask on the first such use, and Full allows the model's choice.
  `secret_apply` may write only inside the positively declared dimensions. A
  request outside a non-empty scope is refused in every permission mode,
  including Full.
- **Prohibitions and refusals are hard.** A clause that reads as a
  prohibition (for example "不要修改 .env.production") denies those targets
  or fields for the references it applies to. An exact use the person refused
  in the approval surface stays refused. A later bare mention in an ordinary
  message does not lift either decision; a new capture is the way back, and a
  fresh approval can lift only an exact-call refusal, never an explicit target
  prohibition. Denials are enforced in every mode, including Full.
- **One approval binds one exact use.** When a dimension is missing under
  Auto/Restricted, or a mention is ambiguous in any mode, the first
  `secret_apply` for that reference asks through the ordinary consent
  surface. The approval is stored as
  `(reference, target, field)`: it authorizes that call, not another target,
  another field, another reference, or a tool-wide rule. A second identical
  call is the same authorized operation and does not ask again. The approval
  is process-local, like the vault; a restart forgets it along with the value.
- **The target family is dotenv files only.** The one path-authority exception
  is a workspace-relative `.env` / `.env.*`; `.git`, `.ssh`, `.aws`, the
  definition trust stores, agent and skill definition trees and the workspace
  bound still apply. The write is the ordinary atomic editor: lock, exact-byte
  compare-and-swap, symlink/junction identity revalidation, descriptor-relative
  replace or the Windows capability path.
- **File permissions are private from creation.** A new file is `0600` on
  Unix, and a replacement keeps that mode on the staged file rather than
  copying a broad destination mode; the rename publishes it at `0600`. On
  Windows the broker stages the new bytes in a sibling file created with an
  owner-only, inheritance-protected security descriptor (`CreateFileW` +
  `SECURITY_ATTRIBUTES`), then renames the staged file into place with
  `MoveFileExW`, which keeps the staged file's DACL. A destination that
  already exists is tightened before the rename; it is never passed to
  `ReplaceFileW`, which keeps the replaced file's (possibly broad) DACL. The
  committed file is verified again. An existing file is tightened even when
  the value is unchanged.
- **A detected candidate the review shows is the complete capture set.** The
  detector reports every plausible value in a credential cue's window, not just
  the first, so a label such as `帐号密码：<user> <pass>` offers both values.
  The runtime still rescans independently after replacing captures: a value
  the review never showed refuses the whole message and rolls back the captures
  (nothing reaches a model). The second scan is a safety boundary, not a
  second review.
- **A refused submission returns the user's draft.** A capture refusal restores
  the raw words and the pictures to the live composer (memory only; the draft
  writer still refuses a text that contains a candidate). A reviewed
  submission records no recallable history entry: the mask is a display form,
  and the raw text is a credential. Text containing a display mask
  (`•••••• (N chars)`) is refused at submission and at runtime admission.
- **Drafts and history do not store an undecided candidate.** The composer
  keeps the raw text in memory while the person edits. A draft containing any
  detected candidate — high-confidence or ambiguous — is not written to disk;
  an old unsafe draft is removed when the client opens (the Desktop rescans
  its persisted drafts at startup and rewrites only the clean ones). History
  entries are masked for every detected candidate before they are written, an
  old history file is sanitized and rewritten on open, and a persisted display
  mask is dropped rather than offered for recall. Ordinary code, templates and
  environment references are left byte-identical.
- **Clarification answers use the same custody.** An answer to an agent's
  question has no review surface, so every detected candidate is captured and
  replaced with a reference before the answer settles. The value never enters
  the durable terminal, the tool result, tool arguments or a provider request,
  and is registered for the durable-plane scrub. A capture that cannot complete
  refuses the answer and leaves the question live. A retry of the same answer
  matches the durable terminal through the vault values; a conflicting answer
  is refused, and captures a retry created are revoked. Only the references
  that attempt created are revocable: quoting a reference the person already
  owned is not authorship, and revoking it would destroy a legitimate
  capability.
- **A definite refusal revokes the captures it created, without waiting for
  the TTL.** A submission the runtime refused before any turn or journal row
  adopted its values (an unsupported attachment, a capability refusal, a
  recovery gate, a storage failure while staging) revokes those captures
  synchronously. A same-command-id retry whose journal row already exists
  keeps that row's text and references and revokes the retry's fresh
  captures. The 12-hour TTL remains only for outcomes no participant could
  decide — a dropped handler, a vanished client, a dead process. An unknown
  outcome is deliberately not revoked: a credential a running turn is using
  must not be destroyed on a guess.
- **A failed clarification delivery reopens the same draft.** The client's
  restore envelope carries the typed fields, option picks, settled questions
  and staged pictures. A retry submits the same words under the same command
  id; a blank question would silently discard input the person already gave,
  and can even change the answer.
- **The host can generate a credential the model never sees.**
  `secret_generate` mints 128 random bits, captures them in the session vault,
  and writes them to an owner-only file under `~/.leveler/secrets/<session>/`.
  The model receives the reference and the path, never the value; the person
  can read the file, and the model can use the reference through
  `secret_apply`. This closes the delivery gap where a model-generated password
  was redacted from the answer with no way for the user to obtain it.
- **A tracked repository target needs the user's own naming.** In Auto and
  Restricted, `secret_apply` refuses a `.env` inside a Git repository that
  `.gitignore` does not cover unless the user's own message named that exact
  target. Ignoring the file is the other safe path. Full is the person's
  explicit no-confinement choice: the write proceeds with the visibility
  warning.
- **The plaintext acknowledgement is a per-command decision.** It is carried
  by that one `SubmitUserInput` / `SteerUserInput`, never stored as custody,
  never combined with captures, and never reused for a later command. It
  means "the model and provider may see these bytes"; the ordinary
  model-visible sanitizer still keeps the value out of the local session
  store.

## Channels

| Entry | Detection and review | Capture | Plaintext |
| --- | --- | --- | --- |
| TUI chat / Goal / Steer | review opens for every finding | yes | explicit choice in the review |
| `/secret` | masked paste, no detection needed | yes | n/a |
| Clarification answer | runtime captures every finding; no review surface | automatic | not offered |
| Resume | the replayed text goes through the same admission | yes when captured before | explicit choice |
| Older clients (`SubmitMessage`, `SteerCurrentTurn`, …) | no review surface | no | no; any finding is refused |
| Direct client / IPC | same runtime admission | yes when it sends the new command | per-command ack |
| Desktop chat / safe paste | host scan review before send | yes | explicit choice in the review |
| `leveler run` (headless) | no review surface | no | only `--allow-plaintext-secrets` |

A client cannot set `plaintext_secret_ack` on behalf of a tool or a model: the
tool surface has no client-command channel. The local socket and the optional
TCP endpoint require the runtime access token; a same-user process that is not
confined can read that token and act as the user. The product does not claim
process isolation between same-user processes.

## Honest limits

- A detected candidate is not proof of a credential, and no detector catches
  every unknown format. `/secret` is the guaranteed lane for anything the
  detector cannot name.
- Detection is local and bounded; it does not claim a real-world recall rate.
  A false positive removes a draft or masks a history line; it does not send
  or rewrite the message.
- Use scope is structural, not semantic. A bare `.env` mention in an admitted
  message with exactly one reference is treated as an authorization; the
  broker does not understand "background" or "for example". In messages with
  several references such a mention grants nothing, and an explicit
  prohibition is honored in every mode. State the target and field you mean,
  and use a prohibition when you mean one.
- The written `.env` is plaintext on disk. Anything that can read that file
  after the write can leak it. Full mode provides no filesystem or network
  isolation; under Auto/Restricted the existing sandbox and permission mode
  decide who can read it and where a process may send it. Windows protection
  is the file's DACL, not encryption: backups, volume shadow copies, memory
  copies and administrators remain outside it.
- Memory copies are zeroized on drop, but the allocator, the OS (swap, core
  dumps) and child processes are outside this boundary.
- `secret_inspect` verifies presence and non-emptiness, never the value and
  never a live provider connection.
- The vault is process-local. A restart loses every value and every exact
  approval recorded in the consent surface; the transcript keeps dead
  references and the user must provide the credential again. A revoked or
  expired reference never resolves, and the user cannot revive it by merely
  mentioning it.
- A clarification answer is captured without a review step. The runtime never
  sends the value in plaintext, but the person did not see a per-value
  confirmation. A value the detector misses in an answer still reaches the
  model as typed text; `/secret` and the normal message review are the lanes
  that show what was detected.
- Retry matching for a captured clarification answer compares the non-secret
  text and the reference count, then the vault values when the first capture is
  still alive. After a runtime restart the first value is gone from both sides;
  a structurally identical retry is accepted as the same decision, so two
  different same-length values in an identical sentence cannot be told apart
  in that state. The terminal itself is immutable either way.
- A generated credential is written to `~/.leveler/secrets/<session>/<name>` at
  owner-only permissions. It is not deleted when the session ends or the
  reference is revoked; the user (or the host's cleanup) owns that file. A
  Full-mode agent can read it through the ordinary shell tools, as it can read
  any file.
- A multi-line value (an unencrypted PEM block) can be captured but the 1.0
  dotenv writer refuses it rather than writing an invalid quoted value.

## Implementation map

| Component | Location |
| --- | --- |
| Detection and use-scope extraction | `runtime/crates/leveler-core/src/secret.rs` |
| Vault, references, use scope | `domains/coding/leveler-execution/src/secret_vault.rs` |
| Admission transform | `products/codeleveler/leveler-app/src/secret_input.rs` |
| Wire types | `products/codeleveler/leveler-client-protocol/src/secret.rs` |
| Broker tools (`secret_apply`, `secret_inspect`, `secret_generate`) | `domains/coding/leveler-tools/src/tools/secret_apply.rs` |
| Path authority | `domains/coding/leveler-execution/src/workspace.rs` |
| Atomic editor | `domains/coding/leveler-tools/src/workspace/editor.rs` |
| TUI review and `/secret` | `products/codeleveler/leveler-tui/src/overlay/secret.rs`, `reducer/` |
| Headless input refusal | `products/codeleveler/leveler-cli/src/run_cmds.rs` |
| Windows private DACL | `capabilities/leveler-win-confine/src/lib.rs` |
