<p align="center">
  <img src="assets/brand/codeleveler-app-icon-512.png" width="88" alt="CodeLeveler logo">
</p>

<h1 align="center">CodeLeveler</h1>

<p align="center">A coding agent that works in your local repository</p>
<p align="center"><a href="README.zh-CN.md">中文</a> · <a href="LICENSE-APACHE">Apache 2.0</a></p>

CodeLeveler reads code, edits files, and runs tests in your local workspace. Inspect tool output and diffs in the terminal, reopen a session later, or run a task directly from the CLI. Choose BigModel, DeepSeek, Moonshot/Kimi, OpenAI, Anthropic, or another OpenAI-compatible provider.

## Product quality goals

CodeLeveler pursues four long-term qualities together: **reliability** (execution, state, persistence and delivery evidence match the facts), **continuity** (conversations, tasks, context, memory and capabilities flow naturally), **autonomy** (the model understands, plans, discovers capabilities and finishes work on its own) and **efficiency** (less wasted work without lowering quality, security or context completeness). The model owns semantic understanding and execution decisions; the harness provides a reliable environment for facts, permissions, security and persistence. See [Product quality goals](docs/PRODUCT_QUALITY.md) for the full definition and acceptance dimensions.

## Install

[Leveler Computer Use](products/leveler-computer-use/README.md) ships with supported CLI and Desktop packages. Check the bundled version with `leveler computer-use --version`. For desktop tools alone, install the standalone package and run `leveler-computer-use mcp`. System permissions require user consent.

The installer supports macOS (Apple Silicon and Intel) and Linux x86_64. It verifies the archive’s SHA-256 checksum.

```sh
curl -fsSL https://raw.githubusercontent.com/dengmengmian/CodeLeveler/main/install.sh | sh
```

The default install directory is `~/.local/bin`; make sure it is on your `PATH`.

Or use Homebrew (macOS and Linux x86_64):

```sh
brew install dengmengmian/tap/leveler
```

On Windows x86_64, download the matching archive from [Releases](https://github.com/dengmengmian/CodeLeveler/releases), verify its supplied SHA-256 checksum, extract it, and add the directory to `PATH`. Keep `leveler.exe`, `leveler-confine.exe`, and `leveler-computer-use.exe` together.

On Linux, install `bubblewrap` before using restricted commands, for example with `sudo apt install bubblewrap`.

To build from source, see the [contributing guide](CONTRIBUTING.md#build-locally).

## Quickstart

After installing, configure a model provider and open the terminal UI from your project directory.

```sh
leveler login
cd /path/to/your/project
leveler
```

Try asking “Find the test entry points for this project and run the smallest relevant set of tests.” Enter `/help` in the terminal UI for commands, or run `leveler doctor` to diagnose setup issues.

| Task | Entry point |
| --- | --- |
| Inspect and edit a project interactively | `leveler` |
| Run a task directly from a shell or script | `leveler run "find and fix the failing tests"` |
| Reopen a session | `leveler resume` |
| Run a goal with acceptance criteria in the terminal UI | `/goal <task>` |
| Automate pages with isolated environments | built-in browser tools (temporary per Agent session by default) or `leveler browser profiles` |

## Persistent Bots

Open **Bots** on Desktop or enter `/bots` in the terminal UI. Tasks, Workers and automations share the local runtime. New Bots start without knowledge access. Existing grants remain in place.

On Desktop, choose a project and click **+** next to **Bots**, then select **New Bot**. Create a general assistant or describe its role in one sentence. Chat opens immediately. Use the header for tasks, history and settings. In an ordinary chat, use **Hand off to a Bot** to preview text, append it to the destination draft and send it when ready.

Bots and groups share one list. Pin either type, or open **View all** to search and filter. The number beside **Bots** opens pending items across accessible entries, including hidden shortcuts. A row's number shows only its items. Approvals and questions open in the original chat.

In the terminal, enter `/bots`. Use `N` to choose what to create, `/` to search, `f` to filter and `I` to see all pending items. For quick creation, press `c`, then press Enter to create a general assistant and start chatting. You can also describe its role, use Tab to edit its name or press F2 for advanced options. Select a Bot and press Enter to chat, `e` to edit settings or `s` to edit SOUL separately. Space opens the picker for a configurable choice. The initial description becomes part of SOUL. Later description edits preserve existing instructions.

In `/bots`, press `t` for tasks, `w` for Workers, `!` for the selected entry’s pending items or `A` for automations. You can also enter `/bot-tasks`, `/bot-workers` or `/bot-automations` with an optional name or ID. Omit the argument to use the current Bot or choose one from an ordinary session. To renew a schedule grant, review the unattended actions and external effects before pressing `y`. Esc cancels.

Before granting unattended execution, review the Bot’s settings. Scripts can pass the `config_version` from `leveler bot show <BOT> --json` as `--expected-bot-version` to `leveler bot automation create`, `update` or `grant`. Use the stable Bot ID. If the version has changed, review the current permissions before trying again. If omitted, grants use the version the command reads at startup.

For scripts, use `leveler bot create "Reviewer" --description "Check for missing tests and regressions" --json`. All three clients rely on the project Host for the default model, request-approval permissions and tool scope. Use the returned ID to distinguish Bots with the same name.

Choose **Bots → + → Create group** to group 2–12 active Bots in the same project. Choose a recipient above the composer or type `@` in an empty composer. In the terminal, select a group in `/bots`, use the arrow keys to choose a member, then press Enter to chat or `h` to see recent messages. Each group member has a separate session. Recent group text is shared. Images and private conversations stay in their original sessions.

Groups start in manual mode. Open group settings to assign responsibilities or use Bot descriptions. Collaborative mode lets members delegate tasks. Leader mode limits delegation to one chosen member. Routing uses persistent member IDs and stays in the group. The originating task owns the isolated Worker, which uses the selected member’s role and model and the intersection of both Bots’ permissions. Supply a committed revision for code review. Local edits do not automatically reach the Worker. Verify task evidence after the Worker finishes.

In `/bots`, select a group and press `w` to inspect handoffs. Use ↑/↓ to select one, `r` to refresh, `t` to inspect its task or `w` to inspect its Worker. Press `c` in either detail view to request cancellation after confirmation. From the group row, `p` then `y` switches to manual mode and clears the leader. Changes to the mode, membership, roles or leader trigger cancellation requests for active handoffs, except Workers under user control.

In a group session the model can use `group_inspect` to see the roster, responsibilities and permission limits. An optional `member_id` selects one member and `history=true` includes recent public messages from this group.

Set `DEV` and `QA` to two IDs from `leveler bot list --json`. After creating the group, set `GROUP` and `VERSION` to the returned `id` and `version`. This example makes the developer the leader and sets a request threshold for new tasks.

```sh
leveler bot group create Release --member "$DEV" --member "$QA" --json
leveler bot group update "$GROUP" --expected-version "$VERSION" --mode leader --leader "$DEV" --role "$QA=Review" --max-model-requests 20
leveler bot group chat "$GROUP" --member "$DEV"
leveler bot group handoffs "$GROUP" --json
leveler bot group show "$GROUP" --json
```

`group show` reports usage by root task in `task_usage`. Use `--max-model-tokens` and `--max-duration-secs` on `group update` to adjust token and time thresholds. Existing tasks retain their budgets. Limits use observed usage, so in-flight calls can exceed a threshold.

Workers can only access knowledge allowed by both their original grants and the Bot's current grants. Expanding a Bot's knowledge access does not expand existing Workers' access. Read-only Workers cannot write to the knowledge base.

Run `leveler bot list --json` in the project and set `BOT` to the desired ID. Set `TASK` to the task ID returned by the first command. The second command binds the task to the Bot’s home session. Submit evidence after that session produces the file.

```sh
leveler bot task create "$BOT" --title "Report" --accept-workspace-file report.md --min-bytes 6 --json
leveler bot task start "$BOT" "$TASK" --bind-home --json
leveler bot task complete "$BOT" "$TASK" --evidence workspace_file:report.md --json
```

See `leveler bot worker show --help` and `leveler bot automation run --help` to inspect usage and outcomes. Each automation run can create up to eight Workers in total. For read-only remote access, see [Server mode](docs/SERVER_MODE.md).

## Permissions and privacy

The default Auto mode allows ordinary development actions and asks for approval for risky operations. Restricted applies tighter resource and approval boundaries. Full permits unrestricted filesystem and network access at the CodeLeveler layer.

Session records stay on your machine. Model requests may include workspace content and go to your configured provider. See the [security policy](SECURITY.md) for permissions, data flow, and platform limits.

## Update

For Homebrew installs, run `brew upgrade leveler`. For other installs, run `leveler update` to get the stable release.

Windows stages the executable and confinement helper together. If an interrupted update leaves the main `leveler.exe` missing, wait for the updater to exit and run `.\.leveler-update.pending\leveler.exe update` from the installation directory to restore the previous pair offline. Use only the files staged there by your own updater.

## Documentation, help, and contributing

- [Documentation index](docs/README.md) · [Everyday use and troubleshooting](docs/USAGE.md) · [Version history](CHANGELOG.md)
- [Contributing guide](CONTRIBUTING.md) · [Source layout](docs/ARCHITECTURE.md#directory-ownership) · [Coding agent instructions](AGENTS.md)
- [Report a bug or request a feature](https://github.com/dengmengmian/CodeLeveler/issues/new/choose) · [Report a vulnerability privately](SECURITY.md#reporting-a-vulnerability)

## License

[Apache License 2.0](LICENSE-APACHE).
