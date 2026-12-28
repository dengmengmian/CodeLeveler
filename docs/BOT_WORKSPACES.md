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

## Tools, tasks, workers, automation

- Projectless chats see only workspace-independent tools. File, Shell, Git, project Skills and project MCP stay unavailable, including under Full access; Full access removes approval and sandbox restrictions but does not invent an execution root.
- Tasks fix their target at creation (explicit project, verified bound session's context, or explicit projectless). Workers derive their workspace from the task target; a projectless task refuses workers before any session or model request.
- Automation rules fix an execution target at creation — a project or `projectless` — using the existing Scheduler. Changing a Bot's default project does not retarget a rule or invalidate its grant. Retargeting requires a new rule and grant.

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

A Bot database created before workspace decoupling is **not migrated in place**. The runtime rejects Bot operations on it with a clear diagnostic and leaves the file untouched; ordinary Chat, projects, and sessions still work. Use a new/isolated `LEVELER_HOME` for the new Bot model.
