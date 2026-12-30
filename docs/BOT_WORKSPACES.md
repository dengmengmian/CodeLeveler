# Bots across projects

[中文](BOT_WORKSPACES.zh-CN.md) · [Documentation](README.md)

A Bot is a long-lived assistant identity (`<home>/bots/bots.db`, `bots/<id>/SOUL.md`, MindSpace principal `bot:<id>`). A project is an execution context chosen for one conversation, task, or automation rule — not property of the Bot.

## Identity and default project

- Creation requires no project. `default_workspace` is an optional **preselection** for new sessions; it grants no project access and never changes an existing session, task, worker, rule, or grant. Set, replace, or clear it at any time.
- Deleting or archiving a Bot checks every known runtime store for running sessions, pending interactions, and active work. History transcripts and user files stay; the Bot identity reference is cleared in all stores.
- Groups have global identity too. Their collaboration happens in a **GroupConversation** bound to one project or the no-project context, with isolated member sessions, messages, tasks, delegations, and budgets.

## Execution contexts

| Context | Where it runs | Notes |
| --- | --- | --- |
| Project | That project's runtime host | Explicit project or Bot default resolution at session creation |
| No project | No-workspace host | First-class context; no HOME/cwd/fake-workspace fallback |
| Managed session folder | No-workspace host | User explicitly chooses a base folder; the session gets its own directory and is not a project |

An existing session always reopens in its durable context. Opening a different project creates or restores a session in that project; it never rewrites the old session. Desktop keeps its recent conversation per Bot client-side. The project selector in a Bot chat shows the actual scope (`No project`, a project, or `Session folder`) and can switch scope, create a new conversation in scope, open history, or choose a folder.

## Capabilities and permissions

- **Agent Capability Parity:** Bots and ordinary Agents share the same Tool Registry, capability discovery and activation, Skills, MCP, Browser, Computer Use, Native Actions, Web, Code Intelligence, Memory, MindSpace, Subagent, approval, and sandbox mechanisms. A Bot's configuration keeps only `model`, optional `default_workspace`, and `permission_mode` (`request_approval` default / `assisted` / `full_access`); there are no Bot-specific tool, Skills, MCP, or knowledge-directory allowlists.
- In the same execution context, every capability discoverable and executable by an ordinary Agent is equally available to a Bot. Project-scoped Skills, MCP, instructions, and knowledge never leak into another project or a projectless context. A Bot's `/remember`, automatic capture and knowledge contributions use the unified MindSpace Vault Markdown authority: memory lands only in the Bot's own `06-Memory/Bots/<bot-id>/…` (or `Bot×Project`) scope, shared knowledge stays available in the bound Space, and revision provenance keeps the `bot:<id>` principal for audit. There is no Bot-specific memory engine or legacy fallback store.
- Workers retain real execution constraints: no Task/Worker/Group orchestration-management tools, read-only Workers remain limited to the read-only tool subset, and the permission ceiling is the strictest of the Bot, recipient, and creation snapshot with live narrowing. Group rosters project the member's real effective capability surface for the current execution context. Automations keep independent rules, fixed targets, explicit unattended grants, budgets, and definition fingerprints; widening a Bot's permission never inherits an old grant, while name or default-project changes keep it valid.
- Legacy Bot databases — including versions carrying the retired capability allowlist fields — are never migrated or silently widened; the Runtime rejects them explicitly and leaves the file untouched.

## Tasks, workers, automation

- Projectless chats see only workspace-independent ordinary Agent tools. File, Shell, Git, project Skills and project MCP stay unavailable, including under Full access; Full access removes approval and sandbox restrictions but does not invent an execution root.
- Tasks fix their target at creation (explicit project, verified bound session's context, or explicit projectless). Workers derive their workspace from the task target; a projectless task refuses workers before any session or model request.
- The model can list, inspect and manage tasks and Workers only within the current execution target. Group tasks also require the matching conversation. Worker results wake only sessions matching the task target and source. Users can still browse tasks across projects in the global directory.
- Automation rules fix an execution target at creation — a project or `projectless` — using the existing Scheduler. Changing a Bot's default project does not retarget a rule or invalidate its grant. Retargeting requires a new rule and grant.

## Reopening work and reviewing automation

History and pending decisions belong to a specific runtime store and session. Reopen the original project or managed folder when two entries share an ID. A decision must reach the current waiter in the owning runtime. If access narrows, review the new request before approving.

Review the fixed target and the effective permissions, trusted definitions, Skills, MCP tools and knowledge policy before renewing an unattended grant. If the authorized scope changes, the existing grant cannot silently adopt the change. Scheduled work requires an explicit grant. For event rules, review the updated rule and explicitly enable it.

An unattended rule also records the relative names, contents and Unix execute bits of files under each enabled Skill's `scripts/` directory. Review script changes even when `leveler trust show` reports unchanged instructions. [Skill trust](../SECURITY.md#skill-packages-are-content-bound) covers the instructions and references. Running a script still requires the usual tool authorization. The host checks up to 512 entries (including nested directories) and 32 MiB in total across the script trees. Links, unreadable files and over-limit trees block unattended work. Disable unused Skills or fix the package before renewing the rule. These limits apply only to unattended authorization.

An automation can delegate again after a Worker returns. The host groups new results by Worker and attempt. A new attempt can produce new feedback. A repeated notification cannot complete a task. For delegated work, inspect the root task's verified completion evidence and the run's budget and outcome. An unresolved result may need human review after a restart.

## Clients

```bash
leveler bot create "Helper"                 # projectless default
leveler bot create "Reviewer" --project /path/to/repo
leveler bot update "Helper" --clear-default-workspace
leveler bot chat "Helper" --no-project
leveler bot chat "Helper" --project /path/to/repo
leveler bot chat "Helper" --managed-base /path/to/base
leveler bot task create "Helper" "Think" --no-project
leveler bot automation create ... --no-project
leveler tui --no-workspace                    # TUI against the no-project host
```

The TUI also selects the project host from its launch layout (`--repo` or the current directory), and `--no-workspace` attaches to the no-project host. Ordinary Coding sessions and projects are unchanged.

## Legacy data

A Bot database created before workspace decoupling or with the retired capability allowlist configuration is **not migrated in place**. The runtime rejects Bot operations on it with a clear diagnostic and leaves the file untouched; ordinary Chat, projects, and sessions still work. Use a new/isolated `LEVELER_HOME` for the new Bot model.
