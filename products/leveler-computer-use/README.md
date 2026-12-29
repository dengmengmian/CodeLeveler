# Leveler Computer Use

Leveler Computer Use runs locally. It accepts commands or an MCP client over standard input and output. It opens no network listener and requires no CodeLeveler account, configuration, database or separately installed Cua Driver. Individual tools can interact with local applications, files and network services. Connect only trusted clients.

## Install

From the repository root, build or install the standalone component with the workspace lockfile.

```sh
cargo install --locked --path products/leveler-computer-use
leveler-computer-use --version
leveler-computer-use availability
```

On Linux, install the development packages from the Linux step of the release workflow before building. For a release that includes the component, extract the standalone archive for the host and put its executable on PATH. The Unix installer accepts `sh install.sh --computer-use-only`. The full CLI archive and Desktop package already include the same executable. Run `leveler computer-use --version` next to a packaged CLI or use the binary in Desktop's resources/runtime directory.

## Local MCP

Run `leveler-computer-use mcp-config` to print JSON with the installed executable path. Configure an external client to launch the component. Use the absolute path when its directory is outside the client's PATH.

```json
{"mcpServers":{"leveler-computer-use":{"command":"leveler-computer-use","args":["mcp"]}}}
```

In an interactive macOS session, MCP displays the agent cursor over the target window. Pass `--no-overlay` with an unscoped MCP connection to hide it. Background input remains the default.

On macOS, run `leveler-computer-use setup` to check Accessibility and Screen Recording and open the permission guide if either grant is missing. Then launch an agent with the installed server attached for that invocation:

```sh
leveler-computer-use launch codex
leveler-computer-use launch claude
```

Pass agent arguments after `--`. Both commands preserve the client's existing configuration and permission controls.

On macOS, both archives include `Leveler Companion.app`. The Unix installer puts it in `~/Applications`. For a manual install, move the app to `/Applications` or `~/Applications` and open it for desktop permission setup. A new CodeLeveler runtime uses the same app for desktop actions, notifications, scheduled reminders and Mail automation. Notification and Mail consent are requested separately when needed. Grant Screen Recording to Leveler Companion in System Settings → Privacy & Security → Screen & System Audio Recording. For app control, macOS 27.3 and later use System Settings → Privacy & Security → System & App Protection Override: click `+`, choose Leveler Companion, and grant only the apps it should control (recommended), or choose Bypass System Protections to let it control all apps. Each allowed app can ask before control (Ask First) or allow it at any time. Older macOS keeps the Accessibility pane. Clients using the same installed Companion share its macOS permissions. A bare executable without Companion still uses the calling app’s permissions. The guide follows the preferred macOS language (Chinese or English).

macOS ties a permission grant to the app’s code signature. Ad-hoc signed local builds therefore lose existing grants whenever the binary changes, and System Settings can still show the old entry until it is removed and added again. Package releases with a stable signing identity (`LEVELER_CODESIGN_IDENTITY`) so updates keep the Companion’s grants. If the guide keeps waiting while Leveler Companion is already listed, remove it with `−` and add it again with `+`.

With the full CLI, session tools and `leveler computer-use` discover the bundled Companion (including Homebrew’s `libexec`) or an installed copy in Applications. The first desktop request with missing grants opens the permission guide. Diagnostics such as `availability` do not prompt. To attach Companion to an external agent, run either command in a terminal.

```sh
leveler computer-use launch codex
leveler computer-use launch claude
```

The active macOS host shows a Leveler Computer Use menu for following the target app, returning to the calling app, and stopping that Computer Use connection. Stopping clears the cursor. Inspect the target again before issuing another action if an operation was already in flight.

The default surface (`mcp --packed`) lists apps and computer with browser and recording when offered. Use `mcp --legacy-mcp` for detailed discovery of tools such as `list_windows`, `get_window_state` and `click`. Use `mcp --text-only` for detailed discovery with image delivery disabled. Packed mode keeps the detailed tool names callable. Use `mcp --pid PID` to restrict the live computer surface to one process. Append `--foreground` only when the live session may use foreground delivery. The foreground switch applies to live `computer` calls. Detailed tools retain their own delivery controls even when called by name in packed mode. Text-only mode still returns text and structured data. The external client is responsible for authorizing actions before dispatch, including destructive operations and downloads. Do not expose the server to untrusted callers. Keep the connection open for references, screenshots and recording. A client that cancels or disconnects must re-observe before retrying a possible side effect.

## Inspect and operate

```sh
leveler-computer-use list-tools
leveler-computer-use describe click
leveler-computer-use call --text get_guide '{"topic":"menus"}'
leveler-computer-use call check_permissions
leveler-computer-use call list_windows '{"app":"Calculator"}'
```

Use `list-tools --json` for the complete inventory. A one-shot `call` prints structured output when available. Pass `--text` to prefer text or `--raw` to preserve the full MCP result. Names containing an underscore also work directly, such as `leveler-computer-use get_config`. For window and desktop captures, `--screenshot-out-file PATH` selects the SDK file destination. Choose a new path you own. An existing file can be overwritten.

Use the PID and window ID observed in the current desktop session. With an MCP client, call `get_window_state` with those identifiers. Use the returned snapshot ID and row for semantic actions or the capture ID with image coordinates. Re-read the window to confirm the effect. A one-shot CLI invocation has its own session.

On macOS grant app control (macOS 27.3+: System & App Protection Override; older: Accessibility) and Screen Recording for capture to the actual responsible process. On macOS 27.3+ Accessibility may be granted for specific apps only; `availability` and `check_permissions` report the partial scope instead of treating it as full access. Windows requires an interactive desktop. Linux supports X11 and opt-in Wayland (`CUA_DRIVER_RS_ENABLE_WAYLAND=1`), depending on compositor protocols and installed input utilities. `availability` reports the embedded Cua Driver engine through the Leveler contract adapter. Use the tool inventory and `check_permissions` where present for the SDK surface. A headless build alone cannot confirm desktop access.

The bundled SDK derives from [Cua Driver 0.78.0](https://github.com/trycua/cua/tree/d7c182f4d8b3c8adba82927a1d61797c23802313/libs/cua-driver). Update it through the Leveler Computer Use package. This build has no separate driver auto-updater or telemetry client.
