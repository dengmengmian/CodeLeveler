# Everyday use

[中文](USAGE.zh-CN.md) · [Documentation index](README.md)

[Model setup](#configure-a-model) · [Sessions](#sessions-and-background-work) · [Command line](#command-line-runs) · [Review](#review) · [Troubleshooting](#troubleshooting)

## Configure a model

Run `leveler login` to choose a provider and model. Settings live in `~/.leveler/config.toml`. An official provider needs only the API key — endpoint, protocol, context window, output limit, vision and thinking style come from built-in presets:

```toml
default_model = "deepseek/deepseek-flash"

[providers.deepseek]
api_key = "sk-..."
```

A custom gateway adds `base_url` (protocol defaults to `openai_chat`; `openai` is accepted too). An exact model id inherits the built-in preset's facts; an unknown model still works with conservative safe defaults. Any field can be overridden explicitly under `[models."<id>"]`; fields you do not write keep inheriting, and `false`, an empty list or a number is honored as written.

If `models show` lists `max_output_tokens` as `SAFE_DEFAULT`, the displayed number is a conservative request budget. The gateway’s actual maximum is unknown. Set `max_output_tokens` under `[models."<id>"]` to a limit verified for that route. For a custom alias, set `canonical_model` to the exact built-in ID only if the gateway confirms the same capabilities. This inherits the preset and keeps the gateway’s wire model ID.

The main conversation uses the session’s `/thinking` choice, then the model’s `thinking`, then global `thinking`, then `high`. A model’s `reasoning_effort` sets the default for harness calls that request it. Check `models show` for the effective user level before session overrides and `doctor` for unavailable choices.

Capability priority: explicit user fields > capabilities reported by the configured endpoint's `/models` (cached in `~/.leveler/cache/model_capabilities.json`) > built-in preset > safe defaults. Remote metadata never rewrites harness compatibility/replay contracts. `leveler models show <provider/model>` prints the resolved profile and each field's source; `leveler models refresh` re-fetches endpoint capabilities; `leveler config migrate` previews removal of model facts copied by older `leveler login` versions (`--apply` migrates with a backup; `--restore <path>` restores it).

Configuration is read again while the app runs: editing `~/.leveler/config.toml` (or the repository bundle) applies to the next turn, and `/reload` re-reads it immediately without restarting. A running turn keeps the model and provider it started with; a session that never chose a model follows the new default, while an explicit session model choice stays put (`/model default` is the separate action that changes the default). An invalid or partially written file is rejected and the last working configuration stays in force. Settings that can only apply on start-up, such as the UI language, are reported as requiring a restart instead of being reported as applied.

Use `/thinking high` to change reasoning intensity for the session, or `/thinking reset` to return to the configured default. Choices are `auto`, `off`, `minimal`, `low`, `medium`, `high`, and `max`; run `leveler doctor` to check model support. The default is `high`; `max` uses the model's strongest supported level, and `auto` leaves the choice to the provider.

`--deny-network` (`--sandbox` is the legacy alias) is a run-level restriction: it denies the network to `command` processes and to the network tools, and Full permission does not undo it. Desktop automation through `computer_act` drives the user's applications outside the process sandbox and is **not** bounded by this flag; approve or avoid those actions when a run must stay offline. A backend that cannot enforce the denial refuses the command instead of running it with the network open.

A transient provider failure (connection refused or reset, a retryable timeout, 429, a retryable 5xx) is retried automatically with exponential backoff and jitter, without resending the original task. The default budget is 12 retries within 10 minutes; `Ctrl+C` cancels the wait. Change it in `~/.leveler/config.toml`:

```toml
[retry]
max_retries = 12        # retries after the first attempt; 0 disables automatic recovery
recovery_seconds = 600  # ceiling for retries (waits and attempts), from the first attempt
```

A permanent error (authentication, an invalid request, a rejected conversation) is never retried. When the budget runs out the failure is reported as resumable: the task and its completed tool work are kept, and sending a new message continues from there.

### Custom OpenAI-compatible discovery

For a custom gateway such as A2Agent, keep using the existing provider settings in
`~/.leveler/config.toml` (this is a provider entry, not a complete model configuration):

```toml
[providers.a2agent]
base_url = "https://api.a2agent.me/v1"
api_key_env = "A2AGENT_API_KEY"
```

Set `A2AGENT_API_KEY` locally to your own key; never put a real key in shared
configuration or examples. In your manually configured model entry, use
`provider = "a2agent"` and an explicit model ID and limits verified for that
endpoint. A model appearing in a catalog does not establish its capabilities.

Model discovery queries `/models` without running inference. A valid empty
`data` array or a missing `data` field keeps the existing empty-list behavior;
an explicitly non-array `data` value is reported as a malformed listing.
Discovery failure does not remove manually configured models. This example is
configuration guidance, not a claim of live compatibility verification.

## Input and results

- While a turn runs, Enter steers it: the text and any staged pictures are delivered together at the next safe boundary. Tab holds the whole message, pictures included, for after the turn. Esc stops the current execution but keeps accepted, undelivered messages and starts the next turn from them without retyping; Ctrl+C treats the stop as an abort and settles those messages cancelled. Exiting the client stops work without opening a new task.
- When the agent asks a question, answer with text, a pasted picture, or a selected image; a picture-only answer is a real answer. The pictures and the answer share one interaction identity, and the original task continues after the answer.
- `/goal` can open with pictures. Switching to Goal mid-turn together with pictures is not supported yet; the client says so and keeps the draft.
- Use `/goal cancel` (aliases `/goal clear` and `/goal stop`) to end an unfinished goal. This cancels the task and its undelivered input. Press Esc to interrupt the current execution and keep undelivered input. In the TUI, these commands can also cancel a resumable task, including an interrupted Chat. With no task to cancel, they only leave Goal mode. When a client sends the command directly as text, the runtime only clears the mode if no goal is outstanding. For an outstanding goal, it refuses cancellation if several goals await resumption and none is selected, or if an unrelated Chat turn is running. Once the turn ends, resume the intended goal and retry.
- A Goal can require evidence that a test actually ran. For example, use `/goal Run go test -json -count=1 ./... and verify that at least one test ran and passed`. Check that the declared kind is `tests_executed`. The older `tests` and `command` checks still establish only a successful exit. On Unix the built-in foreground command can count passing leaf tests from a complete, trusted Go JSON stream for standalone `go test -json -count=1`, optionally followed by `.` or `./...`. The command, directory and workspace version must match. Directory names with leading or trailing whitespace are unsupported. An empty or fully skipped suite fails the check. Missing or truncated reports and unsupported runners such as plain `python3 -m unittest` leave execution unverified. This relies on the toolchain and test program reporting honestly. The condition establishes that at least one non-skipped case executed and passed; it does not establish that every case the user named ran, and skipped cases alongside a passing one do not fail it.
- When the current model cannot read images, the send is refused explicitly and the full draft is kept. Pictures are never silently dropped, and the client never switches models on its own.
- A picture folded out of the active context stays in the session history. The agent can enable the `media` capability, reopen one with `view_image`'s `ref`, or enumerate this session's pictures with `list`. Another session's picture references are not readable.
- Skills in the workspace are listed by name, scope and description even before the Skills capability is enabled. `load_skill` (and the procedure body) is added by enabling that capability; `/name` still delivers an explicitly named procedure.
- `Ctrl+R` searches input history. Enter restores an entry to the draft without sending it.
- `Ctrl+Z` undoes input; `Ctrl+Shift+Z` or `Alt+Z` redoes it.
- Click a tool-group summary row for details; hovering or keyboard-focusing it shows the expand/collapse hint. Use `Ctrl+O` for the latest execution, or `Ctrl+G` for the final answer.
- Invoke a skill with `/name`. CodeLeveler loads its procedure and lists approved references. It sends reference text to the model as needed during the turn.
- At the end of a completed reply, `[Copy Markdown]` copies the full original Markdown and `[Copy Text]` copies a plain-text version. Click either action, or press Tab from the conversation and Enter on the focused action.
- Type `!` in an empty input to enter Shell Mode; Tab completes commands and paths.
- A shell command runs in a real PTY owned by the runtime. Interactive programs (`sudo`, `less`, `top`, `vim`, a script that reads input) work: the workbench hands the keyboard to the foreground process and restores it on exit. Typed input is never stored or sent to the model, and the session keeps only the command and its exit status, not the terminal screen. One foreground shell runs per session; while an agent turn owns the session, `!command` is refused.
- The Desktop composer accepts `!command` too. A plain command (`!pwd`, `!git status`, `!cargo test`) runs directly and shows its real output, exit code and a stop action; a command that needs a terminal (`sudo`, a pager, an editor, a full-screen program, a script reading the terminal) opens the existing integrated terminal and returns focus to the composer on exit. Neither path makes a model request. Terminal input is not persisted, and another client sees only the command, cwd, status and exit code, never the terminal bytes.
- `/output` opens full local command output; `/copy output` copies it.
- Write and edit title rows show the path and +/− line stats together (for example `Write file  src/main.rs  +9 −0` or `Edit file  Cargo.toml  +6 −2`; zero values use secondary gray). The complete applied diff paints by default; click the head row or press `Ctrl+O` to fold the diff body. Dragging over the diff copies the selected source lines (no gutter, no `+`/`-` marker); `/copy diff` copies the complete applied patch instead.
- `Ctrl+B` moves a running local command to the background; `Ctrl+C` stops that execution.
- Windows Terminal's native `Ctrl+V` submits at newlines and replaces non-BMP emoji with `?` in native console programs. On Windows, `Alt+V` reads the system clipboard directly and inserts it as one paste, preserving newlines and emoji; `Ctrl+V` remains available for images or single-line text.

Open background tasks from the footer to inspect output or stop an individual task. Esc only returns to the list. Closing the terminal does not stop background tasks when connected to the background service.

Without `timeout_seconds`, a foreground command still running after 15 seconds moves to the background and returns a `task_id`. With `timeout_seconds`, the call waits for the command: a deadline up to 120 seconds ends it in that call, and a longer deadline is waited for up to 120 seconds before the still-running process moves to the background (the deadline continues to follow it). A move is not a successful exit: observe it with `get_task` / `wait_task` and stop it with `kill_task`. `timeout_seconds` is a process execution deadline counted from process start. Start a long-lived service with `background=true`; its lifetime follows `background_lifetime` (`goal` by default, or `runtime` / `session` / `persistent`), not the wait budget.

If an agent asks to stop an integrated terminal you opened, Auto and Restricted require **Allow once** from a trusted local interactive client, even in the same session. Denying leaves the terminal running. A write conflict does not authorize stopping the terminal. Finish your work and close the terminal when you want to release its write reservation. FullAccess keeps its no-approval behavior.

Tool summaries show elapsed time from dispatch to completion where reliable timing is available. Reconnecting restores the recorded timing. Approval dialogs start on **Allow once**. Press Esc to deny.

## Credential custody

When you paste an API key, token or password into chat, CodeLeveler identifies it locally and keeps the plaintext away from the model by default:

- A high-confidence or uncertain value opens a review: **Capture securely and continue** (the default), **Send as plain text**, or **Back to editing**. Esc never sends, and the draft is preserved.
- For unknown formats or a missed detection, use `/secret`. It opens a masked field; pasted text is never echoed. After capture, the `[secret:sec_…]` reference is inserted into the composer so you can say where it should go.
- The value goes only into this session's runtime vault. The model receives the reference and calls `secret_apply` so the host can write it to `.env` (or `.env.*`) in the workspace; the model never receives the plaintext from the vault or a tool result (see the next point for the written `.env`).
- The dotenv targets named in your message (`.env`, `.env.*`) and any `FIELD=` assignments in it are the use authorization for that capture. The agent may write only to those targets and fields; a request for another location is refused until you name it explicitly in a message. Full mode removes the approval prompt but does not override this capture authorization.
- Choosing “Send as plain text” is an explicit risk decision: the model request and the provider will see it. Local session storage still goes through the existing sanitizer; plaintext means “the model and provider see it”, not “it is written again to disk”.
- Clients outside the review surface (older clients, direct IPC, and `leveler run`) refuse every detected credential instead of sending it silently. `leveler run --allow-plaintext-secrets` is the explicit plaintext entry point.
- The vault is process-local. After a restart or resume, old references stop resolving and the credential must be provided again. `/secret revoke <sec_…>` immediately revokes one reference in this session.
- The written `.env` is a real plaintext file. Whether another process can read or send it depends on the current permission mode and sandbox; Full mode offers no isolation guarantee.
- Provider API keys are still configured with `leveler login` or `api_key_env`; that mechanism is independent of this feature.

## Sessions and background work

Use `leveler resume` to continue a session. `leveler serve` also keeps work running in the background on Windows, macOS and Linux; on Windows it listens on a per-user local Named Pipe and `leveler runtime stop` requests a clean exit.

If the process that owns background services is lost (crash or kill), `leveler tui` keeps starting: affected tasks become `unknown`, and the startup notice says whether their process was still present. CodeLeveler never signals or re-runs them in that state; use `leveler background list` to inspect what was left, `leveler background logs` for the retained output, and `leveler background journal list` for write reservations that remain unresolved. An unreadable reservation record keeps writes fail-closed; after confirming the process it describes is gone, move it aside with `leveler background journal quarantine <path>` (the raw record is preserved under `settlement-quarantine/`, not deleted).

TUIs in the same project share a runtime. After the last UI disconnects, the runtime keeps working on existing tasks. The idle timer starts when there are no active turns, runtime-owned background tasks, or attached local UIs. It defaults to 30 consecutive idle minutes. `LEVELER_DAEMON_IDLE_TIMEOUT_SECS` sets the timeout in positive whole seconds for a runtime at startup.

During an upgrade, interactive startup waits for a safe handoff if the previous runtime is busy. When the previous runtime reports itself idle with no attached local UI, the new build verifies its process identity and asks it to retire cooperatively: it stops admitting new work and exits after its own work settles. No task is cancelled, no signal is sent, and the decision never depends on the binary path or hash on disk. If work is still owed or a UI is attached, startup states the actual reason and keeps waiting; press Ctrl+C to stop waiting. An instance whose identity cannot be verified is neither adopted nor terminated.

You can keep using the current version while the client and runtime builds match. If the TUI reports a runtime build mismatch while reconnecting, press Ctrl+Q to close that window. Run the `leveler resume <id>` command printed on exit to reopen the session. Different builds of the same version can also trigger this message.

An independent Execution Host reclaims itself after a period with no requests, no live task, and no unresolved spawn intent; a runtime that exits normally also asks it to reclaim. A host that owns a live service does not exit, so the service survives runtime updates. `LEVELER_EXECUTION_HOST_IDLE_TIMEOUT_SECS` sets the reclaim timeout in positive whole seconds (`0` disables it); the default is 30 minutes.

- `leveler runtime status` shows the workspace's runtime identity, build, work counts, and idle eviction status. Use `--json` for structured output. Unavailable fields are `null`.
- `leveler runtime stop` requests a clean exit when the runtime can safely retire. It reports a reason and returns a nonzero exit code if work is active, the runtime changes, or safe retirement cannot be verified.

A normal TUI exit cancels the active turn and stops background tasks in that session, waits for cleanup, and leaves other sessions running. Tasks in the shared runtime continue when a connection drops or the client is forcibly stopped.

## Command-line runs

`leveler run "task"` runs a Chat turn: the model investigates, edits, runs tools and answers. Add `--collaboration goal` to drive the task through the durable goal lifecycle until an explicit completion. Run `leveler run --help` for options.

```sh
leveler run "add an empty-input regression test for the parser" --parallel 2 --output jsonl
```

Parallel runs need a clean, committed Git working tree. They create candidate branches and worktrees, commit verified candidates, and integrate successful candidates into your current branch. Candidates inherit the parent run's permission profile, network restrictions, model-step limit, and state directory.

Parallel runs reject `--commit`, `--push`, `--pr`, `--branch`, and `--pr-base` before starting. For single-task runs, shipping failures return a nonzero exit code in both output formats. A candidate setup, execution, or commit failure ends the run before integration and preserves the original cause. If worktree cleanup fails, warnings and the persisted terminal record include the remaining paths. Any completed integration stays in place.

Single-task delivery takes a Git baseline before execution. It creates a commit from verified task edits only. Pre-existing changes to a target, ambiguous histories or paths, unsupported hooks and edits without a complete content witness require manual review. An unrelated staged file stays staged. Push requires a single pinned destination with a published parent and an unchanged target. It never retries an uncertain write. A local commit that is not already the remote branch tip is not published: automatic push stops when the branch has unpublished history, when the remote is ahead, when the two sides have diverged, when the push URL changed, or when a pre-push hook is installed. The local commit and the working tree stay in place. Pull requests require a verified GitHub destination, the selected head and a matching URL.

For example, run `leveler run --output jsonl --commit --branch review/my-task -- "Update the example"` in a repository with a committed HEAD. Read `shipping_completed` or `shipping_failed` before the terminal event. The error on a shipping failure is a string. The optional fields `commit_status`, `push_status`, `pr_status` distinguish confirmed results, skipped steps and unknown outcomes. A missing boolean does not mean false. Check local HEAD, the index, the remote branch and the PR before manually retrying. A hard kill may leave an index lock. Inspect its owner first.

A definitive rejection of the target ref sets `push_status` to `failed`. An absent gh skips PR creation. A launch failure sets `pr_status` to `failed`. When creation is uncertain, `pr_status` is `unknown` and `missing_pull_request` is omitted. Verify before retrying.

A missing task, conflicting model and resume options, or parallel shipping arguments cause `run` to exit with 2. On a read failure, `memory show --json` writes an error object to stderr with code `invalid_path`, `disabled`, `unavailable`, `not_found` (no indexed record), or `read_failed`.

For single runs, `stop_reason` describes the agent. Use the process status and terminal `exit_code` for the command as a whole, with `shipping_status` describing delivery. An interruption may return 130 even when an earlier step succeeded. An already confirmed delivery survives a late interrupt. A closed JSONL reader may yield 141 without a terminal event. Parallel results use a separate aggregate event. Argument parsing may fail before the event stream starts.

## Scheduled automation

`leveler schedule` keeps definitions in `~/.leveler/state/schedules.db`. Definitions are user-global and each runs in the workspace it names (the current repository by default). Create a daily shell run:

```sh
leveler schedule add --name nightly --command "cargo test" --daily 02:00 --timezone Asia/Shanghai --grant-unattended
```

Choose one action (`--command`, `--native-action ID` with `--native-input JSON`, or `--agent-goal TEXT`) and one trigger (`--at RFC3339`, `--every SECONDS`, `--daily HH:MM`, `--weekly mon,wed --local-time HH:MM`, or `--cron "..."` with `--timezone IANA`). `--session-policy continue|fresh`, `--overlap skip-if-running|queue-one|allow-concurrent` (`allow-concurrent` requires `fresh`), `--misfire skip|run-once` with `--misfire-grace SECONDS`, and `--timeout SECONDS` set the rest of the policy.

A run that happens with nobody present needs `--grant-unattended`; add `--allow-external-side-effects` when the action sends or changes something outside the workspace. Changing the action, workspace, trigger, permission mode or that choice invalidates the grant: use `leveler schedule grant <id> [--allow-external-side-effects]` for the new identity. Full permission does not replace a grant.

`leveler schedule list|show|update|runs|pause|resume|run-now|cancel|remove` inspect and manage definitions. `leveler schedule dispatch` runs one pass; `--occurrence <id> --follow` executes exactly that run-now slot and observes it to its terminal fact instead of an unrelated due occurrence, and `--follow` requires `--occurrence`; `leveler schedule serve` keeps dispatching in the foreground. On macOS `leveler schedule enable` registers a launchd agent, and on Windows a per-user Task Scheduler task; `disable` and `uninstall` remove it, `status` and `wakeups` report it, and `doctor` lists checks. Linux has no wakeup backend and reports that; use `serve` or a system scheduler that calls `dispatch`.

In the TUI, `/schedules` opens the definition list, detail and edit form. The agent has the same operations through the `schedule_inspect` and `schedule_manage` tools.

### Session-level wakeups

To keep working inside the current conversation on an interval (for example, checking another project for changes every minute and reporting here), the agent uses the `session_schedule` tool instead of writing a `while true` loop. The tool belongs to the `schedule` capability pack, operates only on the current session, and is unavailable to subagents:

- `create` takes `prompt` and `interval_secs` (1 second to one year), plus optional `name` and either `expires_in_secs` or `expires_at` (at most one year ahead). It needs no unattended grant and never creates a `schedule_definitions` row.
- `list`, `pause`, `resume` and `cancel` inspect the current session's wakeups, stop firing while keeping the declaration, restart the interval from the resume time, or remove it permanently.

When a slot is due, the runtime starts a new turn in the **same session**, using that session's model, live permission profile and normal approval flow; it does not invent unattended authority or run a separate shell. Between triggers no model or shell is used. If a turn is already running or user input is waiting, due triggers wait at low priority and merge into one later follow-up turn instead of interrupting the active turn. Declarations are persisted in the user schedule store but fire only while the session is open (a client is subscribed to its event stream) and not archived: closing the session stops triggers, reopening restores unexpired wakeups with at most one catch-up slot, expired wakeups never fire and cannot be resumed, and deleting the session removes its wakeups. Session wakeups stay separate from unattended automation: `schedule_inspect` / `schedule_manage`, grants and OS wakeup semantics are unchanged.

## Task workbench and diagnostics

`/tasks` opens one read-only workbench over the current session's goal, child agents, background tasks and reviews, the schedule definitions and their last runs, and every durable session in the global store. `Tab` switches Active / Recent / All; Enter opens the existing detail page (Activity, Goal, or the Schedules page); `x` cancels a current-session task through the runtime; `r` re-reads the two snapshot sources. Session rows carry a snapshot time; child and background rows update live. Cross-workspace sessions are read-only here because this runtime cannot open another workspace's store.

`/doctor` opens structured diagnostics: runtime connection, build, session validity and crash window; configuration; provider credentials; model reasoning; MCP configuration; permission profile; sandbox capability; and terminal capability. Each row has a stable id, a typed status (`pass`, `warn`, `fail`, `unknown`, `not checked`, `not applicable`), observed evidence and an optional existing action. `UNKNOWN` and `NOT CHECKED` are never shown as a pass. `R` re-runs the shared checks; the page is safe while a turn runs and never calls a provider. Live MCP connection state is not exposed yet, so that row says so. `leveler doctor --json` prints the same findings as a machine-readable report.

### Child agent sessions and follow-up

Each delegated child owns an independent persisted session under its parent session. Opening a child reads only its real recorded transcript, never the parent conversation; system context is excluded and sensitive tool parameters/results pass through the same redaction as the parent transcript. Events and history carry both the owning parent session id and the child id, so sibling children and different sessions never bleed into each other.

A settled child with a recorded spawn spec and history can receive a new user turn in its own context. The follow-up runs through the same restricted executor (role, read-only/write scope, model, approvals and Bot/session binding) without restarting the parent task or re-settling the original delegation; the parent summary reflects the child's live activity. Follow-up submissions use the ordinary credential admission, reject empty/oversized input and `!command`, and allow only one live activation per child. Cancellation requests the running token without releasing occupancy until that activation actually exits; an activation left open by a crash is reported as lost/unknown rather than cancelled. Legacy children with no session history stay read-only. Children of a Bot session follow the same public path and Bot session fence.

## Native actions and computer use

`leveler native capabilities` reports whether Mail on macOS or Outlook on Windows is installed, running, signed in and allowed to be automated. `leveler native action` runs one deterministic action without a model:

```sh
leveler native action --action mail.draft.create --to you@example.com --subject "Weekly report" --body-file report.txt
```

The actions are `mail.draft.create`, `mail.send.open_ui`, `mail.send.submit` and `mail.sent.check`. A timeout or an unrecognized result is reported as `unknown` and is not retried. macOS requires Automation permission for the target application; an unresolved consent prompt is reported as `unknown` rather than assumed.

[Leveler Computer Use](../products/leveler-computer-use/README.md) also runs independently. An external client can launch `leveler computer-use mcp` from a bundled install or invoke the adjacent `leveler-computer-use mcp`. Connect only trusted clients. Both use the caller's OS permissions. The standalone Linux component supports X11 and opt-in Wayland. The following tools belong to the CodeLeveler agent.

On macOS 15 and later, `computer_record` starts, inspects, stops or cancels silent local MP4 capture. Capture runs at up to 60 fps depending on screen activity and system load. The default desktop pointer is a compact black arrow with a white outline and a soft blue glow. Built-in display recording uses the classic black-and-white arrow with a stem and no glow. Single-window capture omits the separate agent overlay. Specify the target, time limit and new output path at start. Use the same session and recording ID for subsequent controls. Cancellation discards unpublished output. This requires Screen Recording permission. Video stays local by default.

When configured, Leveler Companion uses the same Screen Recording grant for screenshots and video. Get a window ID with `computer_observe`, then check a window or control with `computer_verify`. For window 42, use `{"window":42,"expect":[{"window":{"exists":true}}]}`. A window action in `computer_act` can also include `"verify":{"expect":[{"window":{"exists":false}}]}` to check that the original window closed. Only `satisfied` confirms the expectation. The tool reports `unsatisfied` for an unmet condition and `unknown` for insufficient evidence. Verification is reported separately and never retries the action.

The model-facing tools are `native_capabilities`, `native_action`, `native_verify`, `computer_observe`, `computer_act`, and `computer_verify`. The computer-use tools need app-control permission and Screen Recording on macOS (UI Automation on Windows); on macOS 27.3+ app control may cover specific apps only, and availability reports that partial scope. They report availability at call time, and revalidate every observation reference against the live UI before acting. They appear only when the platform backend is compiled in; Linux has neither.

Leveler Companion.app handles desktop actions, notifications, reminders and Mail automation on macOS. For packages that include Companion, the installer places it in `~/Applications`, Homebrew uses the formula’s `libexec`, and Desktop embeds it in the app. Session tools and `leveler computer-use` prefer the bundled app, then check the user and system Applications folders. Ordinary chat and `leveler computer-use availability` do not prompt. The first desktop request with missing app-control or Screen Recording access opens the permission guide in Chinese or English according to the preferred macOS language. On macOS 27.3 and later, app control is granted in System Settings → Privacy & Security → System & App Protection Override: click +, choose Leveler Companion, and allow only the apps it needs or choose Bypass System Protections for all apps. Screen Recording remains in Screen & System Audio Recording; older macOS keeps the Accessibility pane. Clients using the same installation share its grants. Run `leveler computer-use setup` to check manually. Notification and Mail consent are requested on demand.

In an ordinary Assisted chat on macOS, the built-in desktop tools use OS grants without per-call CodeLeveler prompts. Explicit approval rules, Plan and read-only restrictions still apply. With `--deny-network`, desktop tools retain their existing approval rules.

## Continuing a Claude Code or Codex session

In the TUI, `/resume-claude` and `/resume-codex` list local sessions for the current workspace; pass a session id to skip the picker. CodeLeveler reads the source store without modifying it, imports the chosen session as a new native session with a bounded briefing, and continues from there. The briefing quotes the task and the state the source ended in instead of copying the transcript. A workspace mismatch is reported before the import, and a claim the other agent made (including "done") stays unverified until it is checked against the current workspace. The model can read the original transcript with the `foreign_session_history` tool.

## Browser and search

Browser automation discovers installed browser candidates read-only and automatically selects a qualified one: Chrome, Edge, Chromium, and other Chromium-compatible browsers (for example Brave) that pass a real CDP verification. Ordinary users do not need a `[browser]` config. First use or **Test connection** verifies the protocol and capabilities in an isolated temporary profile; results are cached by executable identity and invalidated when the program is upgraded or replaced.

`[browser].default` still accepts `chrome` / `edge` / `chromium` / `safari`, and also a custom id or a discovered candidate's stable id. Safari stays opt-in, needs Remote Automation, and has no console, page-error or network inspection.

Advanced users can add a portable or unregistered browser manually; Desktop's **Add browser** resolves an application or executable and writes `[[browser.custom]]`:

```toml
[browser]
default = "my-browser"

[[browser.custom]]
id = "my-browser"
name = "My Browser"
executable = "/Applications/My Browser.app/Contents/MacOS/My Browser"
```

`executable` must be an absolute path with no shell command or arguments. Saving defaults and adding/removing entries applies from the next turn without restarting the Runtime; removing an entry never deletes the browser application or its Profile. Settings can **Test connection** for a candidate in an isolated profile with cancellation and without reading real user data. CLI diagnostics share the same discovery/verification path: `leveler browser list`, `leveler browser rescan`, and `leveler browser test <candidate-id|product>` (read-only list/rescan never start a browser).

### Browser environments

Each Agent session (including each delegated child) lazily gets its own temporary browser instance and ephemeral data directory. A session that never uses the browser starts no browser process. Named persistent environments are separate and are managed in **Settings → Agent & skills → Browser environments** or with the CLI:

```sh
leveler browser profiles create --name Personal --browser chrome --mode headless --kind persistent
leveler browser profiles list       # configuration, live occupancy and legacy hints
leveler browser profiles show Personal
leveler browser profiles update Personal --name "Personal QA" --mode headed
leveler browser profiles set-default ephemeral
leveler browser profiles open Personal --headed    # sign in manually; close the window to finish
leveler browser profiles open Personal --headless
leveler browser profiles remove Personal           # removes configuration; data stays
leveler browser profiles delete-data Personal --confirm  # deletes managed data only
leveler browser profiles enable-legacy --project <project-key> --browser chrome  # opt-in in place
```

A profile keeps its stable `prof_…` id when the display name changes. Managed data live under `<home>/browser/` with a real OS profile lock. A persistent environment is exclusive across CLI processes, Desktop and Agent sessions: a second owner gets `ProfileBusy` and the existing browser is not closed. Removing configuration never deletes data, including legacy project profiles. Explicit data deletion requires `--confirm` and does not touch legacy directories. Existing project profiles stay in place and are never imported, copied or renamed automatically; `enable-legacy` references them explicitly.

The three native tools remain `browser_tab`, `browser_act` and `browser_inspect`. `browser_tab` accepts an optional `environment` parameter holding a Host-issued environment id from the list above (never a path) to select a configured environment for that session; when omitted, the session's active or default environment is used. Only `browser_tab` accepts `environment`; `browser_act` and `browser_inspect` act on the active environment/tab and do not accept that parameter. The default is the temporary environment, so ordinary use needs no configuration. Effectful actions state their result honestly: refusal before dispatch reports `outcome: not_sent`, while cancellation, timeout or disconnect after dispatch reports `outcome: unknown`, and a successful act reports that input was dispatched, not that the page or server completed the business action. Runtime never replays an unknown non-idempotent action; verify the page or server state before retrying.

Web search is configured separately from the conversation model. Add this to `~/.leveler/config.toml`:

```toml
[web.search]
provider = "deepseek" # or tavily
api_key_env = "LEVELER_SEARCH_API_KEY"
max_results = 5
timeout_ms = 15000
```

Set the named environment variable before starting CodeLeveler, or put `api_key = "your-search-key"` in `[web.search]` in your local `~/.leveler/config.toml`. A non-blank `api_key` takes precedence over the environment variable. If the key is omitted or blank, CodeLeveler uses `api_key_env` or the provider's default variable (`DEEPSEEK_API_KEY` for DeepSeek, `LEVELER_SEARCH_API_KEY` for Tavily). The `[web.search]` table enables search independently of the conversation provider.

`leveler config show` reports the resolved provider, base URL, and credential status with the key value hidden. `leveler doctor` reports a `config: web search` finding. Inside a confined command, both identify the sandbox home as separate from the host runtime configuration. UI links use your system browser.

## MCP servers

CodeLeveler can call tools from MCP servers. A stdio server is a local program. A Streamable HTTP server is an `http://` or `https://` endpoint. Both show up as `mcp__<server>__<tool>`. One server failing to connect does not remove the others.

Stdio, unchanged from earlier versions:

```toml
[[mcp_servers]]
name = "filesystem"
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]

[mcp_servers.env]
GITHUB_TOKEN = "GITHUB_TOKEN"
```

`env` values are environment-variable names, not the secrets themselves.

Streamable HTTP:

```toml
[[mcp_servers]]
name = "devorder"
transport = "streamable_http"
url = "http://127.0.0.1:8081/mcp"

[mcp_servers.headers]
X-API-Key = "DEVORDER_MCP_API_KEY"
```

Or `leveler mcp add devorder --url http://127.0.0.1:8081/mcp --header X-API-Key=DEVORDER_MCP_API_KEY`. A bearer token is `--bearer-env SOME_TOKEN` or `bearer_token_env = "SOME_TOKEN"`; CodeLeveler sends `Authorization: Bearer <value>`. Header values are environment-variable names. Do not put a token in the URL. HTTPS verifies the server certificate. OAuth 2.1 is not implemented: a server that only speaks OAuth cannot be used by pasting a bearer token and calling that OAuth.

`leveler mcp list` prints the transport, the URL, and header names. `leveler doctor` warns when a referenced variable is unset. The Tools view shows a call after it runs; connection state is in the log (`MCP server connected`, including the negotiated protocol version and tool count).

## Review

In the terminal UI, enter `/review` to start a manual, read-only review. Each review has its own ID, budget, cancellation, and saved report. This feature was added after v1.0.27. See the [changelog](../CHANGELOG.md) for availability.

### Choose a scope

Enter `/review` on its own to open the scope picker. The default scope is the current task's accepted delivery and the files it changed. To name a scope directly, use one of these forms and add a focus in your own words.

```text
/review Check error handling in the current task
/review @workspace Check uncommitted changes
/review @project Review the project
/review @session <session-id> Examine this run
/review @commit <rev> Review this commit
/review @branch <base> Review this branch against its base
/review @path src/a.rs,src/b.rs Check the boundaries of these files
```

Append `@model provider/model` before the focus to select a model for this review. Enter `/review cancel [review-id]` to stop a running review.

### Review evidence

The reviewer reads the objective, the user's own adjustments, the requested object and, where possible, its diff. For a session or an execution question it can also page through the reviewed session's durable record with the read-only `session_history` tool: turns and their terminal states, events and tool results, user/assistant messages, every model request's tokens and latency, goals and requirement changes, and checkpoints. The tool is bound to the reviewed session — the model cannot name another one — and ordinary agents never see it.

The reviewer's read-only execution surface is `read` plus the single `command` tool, under the same contract as an ordinary agent. The role ceiling makes the workspace read-only at the OS boundary and forbids background processes, so search, listing and Git queries (`grep`, `find`, `ls`, `git log/show/grep/status/diff/blame`) are ordinary shell commands. Code-intelligence tools (`find_symbol`, `read_symbol`, `find_references`, `diagnostics`) are also available without a `capability` round trip, using in-process scan fallbacks rather than a language-server process. A commit or branch review is materialized as an isolated checkout of the resolved revision: `read` and `command` run inside that tree, and the live worktree is never presented as that version's evidence. The isolated repository exposes only the reviewed tip and its ancestors; a later or sibling branch has no ref there.

The review's initial context is built only for that review: the source task's objective and recorded requirement changes (with the user's own quotes), project documentation entry points, and — for diff-shaped objects — a bounded relation prefetch of changed symbols and cross-file call sites. When cross-session memory is enabled, it also receives a bounded recall of relevant topics and a read-only `memory_search` tool; memory is historical context, not current fact, and is verified against the source and the user's request. None of this runs in an ordinary turn.

### Investigations and budget

A Lead Reviewer may launch independent read-only investigations with `spawn_agent` when a review is complex enough to benefit. Each investigation starts its own conversation, receives a self-contained objective, and inherits the same reviewed object, read-only tool surface and permission boundary. It cannot write, start a background process, change scope, choose a different agent or delegate further; its `command` is the same confined read-only execution the reviewer holds. Read tools are confined to the reviewed workspace; host files outside it and credential files are not review evidence. Several investigations can run in parallel, foreground or background; their findings are attributed to the child that reported them, and their structured facts, examined scope, unresolved questions and limitations return to the Lead Reviewer as evidence. The Lead Reviewer remains responsible for verifying and synthesising the single final report — a child's report is not a verdict. A simple review does not need to delegate.

A review honors the project configuration's `limits` for tokens and cost and its 20-minute wall bound. Those caps are **shared** by the Lead and every investigation: a child never receives a fresh full budget. When the budget runs out, the review stops issuing new requests, keeps the facts it obtained, and states the incomplete scope honestly.

### Read the report

Once the review ends, click its conversation card to open the saved report. The card shows severity counts, the total number of findings, and whether the source changed. The card and report remain available when you reopen the session. If the reviewed object changed during the run, the report flags it.

The reviewer records findings with an optional dimension (code, business, security, architecture, test, delivery, session), P0–P3 severity, confidence, evidence, impact, a fix direction and whether it reproduced them. It also declares a structured verdict through `report_review`: a conclusion (issues found / none found / inconclusive), per-dimension coverage (reviewed, partial, not reviewed, not applicable), and limitations attributed to the environment, permissions, tool capability or the requested scope. The runtime records what was declared; it never derives these from the report prose or finding counts. A finding is information: it never blocks a goal or changes a turn's terminal state.

Investigator findings arrive at settlement as **candidates**, never as formal defects. The Lead Reviewer alone decides each one with `adjudicate_finding`: `adopted` (a formal finding, optionally with an adjusted severity/confidence/title), `rejected` (evidence against it; never counted), `duplicate` (same root cause; merged into a named finding), or `unresolved` (still undecided). A candidate the Lead does not mention stays unresolved; the runtime never adopts or rejects one implicitly. The formal defect count is the Lead's own findings plus explicitly adopted candidates; pending candidates are reported separately, and rejected or merged candidates remain in the record for traceability without inflating the count. Several investigators reporting one root cause should be merged into one finding.

The `report` field of `report_review` is the **formal report body**: complete, standalone, and explicitly submitted by the model. The final chat message is stored and shown separately and never replaces the report. Every `report_review` is a full revision bound to the evidence revision at submission. A new investigation result, a finding from the Lead, or a changed adjudication advances that revision. If the report is not resubmitted, the review can still complete and the report is marked as missing newer evidence.

`Completed` means the reviewer reached a clean end, not that no defects exist. A declared coverage of `reviewed` is the reviewer's statement about its own scope, not a runtime proof. `No findings` is not proof of correctness or security. An incomplete or cancelled review keeps whatever it had already established and says what stopped it.

## Server Mode

`leveler server` runs a single standalone process exposing a versioned HTTP REST + SSE API over the existing Application, Runtime, Session/Turn state machines, Provider, tools, permission approvals, Execution Host, SQLite persistence and recovery. It leaves the local `leveler serve` runtime host unchanged and introduces no cluster control plane, worker registry, gateway or external datastore.

```bash
export LEVELER_HOME=/data
leveler server \
  --repo /workspace \
  --listen 0.0.0.0:8080 \
  --token-file /data/secrets/server-tokens.json \
  --model deepseek/deepseek-flash \
  --ready-file /data/ready.json
```

- `LEVELER_HOME` must be explicit and absolute (no temp-dir fallback); `--home` also works. One instance owns one `LEVELER_HOME` (exclusive `<home>/run/server.lock`; a second instance fails fast), one writable workspace root, one listen address and one token set. Never mount the same writable workspace into concurrent instances; external orchestration must guarantee exclusive write access.
- The token file must live under `<LEVELER_HOME>/secrets/` (masked from the non-Full agent sandbox), mode 0600, owned by the current user, and not a symlink. JSON shape: `{"tokens":[{"name":"...","scopes":["read"|"write"|"admin"],"token":"<>=32 visible ASCII characters>"}]}`. Tokens are never printed, logged, or written to the ready file; rotation requires replacing the file and restarting. SIGHUP is logged and ignored.
- Defaults: `FullAccess` and process-wide `AutoApprove` are off; only explicit deployment flags `--allow-full-access` / `--auto-approve` enable them. HTTP does not expose direct shell/terminal execution, `Quit`/`ShutdownWhenIdle`, `SetDefaultModel`, diagnostics/settings/raw tool output, MCP or schedule management, path-based attachment import, or plaintext credential capture. `approve_always`/`approve_project` and `trust_current_version` require the `admin` scope.
- Endpoints, error codes, idempotency and expected-version semantics, SSE reconnect behavior, draining and compatibility rules are in the [Server Mode contract](SERVER_MODE.md). `GET /healthz` and `GET /readyz` are public; everything else requires `Authorization: Bearer <token>` and every mutating request requires `Idempotency-Key`.
- Lifecycle: startup takes the home lock and the single-daemon Unix socket ownership, runs the existing restart reap, media sweep and asynchronous startup recovery, then binds HTTP and atomically writes the ready file (no token). Idle eviction is never enabled. SIGTERM/SIGINT begin draining: `/readyz` returns 503 immediately and new sessions/tasks are refused with 503 `draining`, while approvals, clarifications, cancellations, status reads and SSE reconnects for existing work remain available. After `--shutdown-grace-secs` (default 25) the runtime is forced to `Quit` and the process exits non-zero; the next boot converges under the existing recovery contract and never replays unknown external side effects.
- Scheduled tasks: see the scheduling evaluation in the [Server Mode contract](SERVER_MODE.md); `/v1/capabilities` truthfully reports `schedule.resident_dispatch=false`, there is no resident dispatcher in containers, and external systems schedule ordinary tasks through the HTTP API. See [Deployment](DEPLOYMENT.md) and the [deployment capability matrix](DEPLOYMENT_CAPABILITY_MATRIX.md).
- Server refuses a non-blank plaintext Provider or `[web.search]` `api_key` in `config.toml` at startup without echoing it; deployment must inject keys through `api_key_env` and environment variables (local CLI/TUI config behavior is unchanged). HTTP is plaintext and belongs behind a private network or a TLS-terminating ingress gateway; no built-in TLS.

## Troubleshooting

Run `leveler doctor` to check models, terminal support, and system capabilities. Use `leveler trace` to inspect session records. Check for private content before sharing them.

Independent `web_fetch` / `web_search` calls in one model round may run concurrently (at most three requests in flight); results still arrive in the original call order. A process-wide budget sits outside that per-round bound: all sessions together may keep at most 8 requests in flight, one session at most 4, one destination host at most 4, and one search provider at most 2 concurrent requests and 20 starts per second. These are runtime resource bounds, not vendor quotas; the provider's own 429 remains the authoritative quota signal. Waiting for user approval holds no execution permit. If a web call waits too long before execution, in the resource queue, or after completion, the log records one `leveler::web_slow` line with the phase breakdown. Set `RUST_LOG=leveler_web_latency=debug` to see every phase of each call.
