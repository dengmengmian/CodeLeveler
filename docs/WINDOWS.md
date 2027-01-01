# Windows

CodeLeveler runs natively on Windows x86_64 (Windows 10/11). Native Windows does not require WSL; Git Bash is optional. The notes below describe what has been verified on a real non-elevated Windows 11 machine and what remains limited.

## Requirements

- Windows 10/11 x86_64, PowerShell 5.1 or PowerShell 7 (`pwsh`), and the MSVC C++ runtime when building from source.
- Keep `leveler.exe`, `leveler-confine.exe` and `leveler-computer-use.exe` (and `vcruntime140.dll` in packaged builds) in the same directory.
- Desktop source builds use Node.js 24 and Electron 44 from `products/codeleveler/desktop`.
- Long paths: atomic runtime state/journal/checkpoint files use extended (`\\?\`) paths, but SQLite session databases still depend on the Windows long-path setting; keep state directories reasonably short if `LongPathsEnabled` is off.

## Build and run

```powershell
cargo build -p leveler-cli --bin leveler
cargo test -p leveler-execution --lib --locked
.\dev.cmd fmt-check
.\dev.cmd arch
.\dev.cmd catalog validate
```

`dev.cmd` is the Windows entry point for the repository development tooling. `dev.cmd fmt-check` checks every workspace package through batched rustfmt calls (the plain `cargo fmt --all -- --check` command can hit the Windows command-line length limit).

## Shell, terminal and background work

- Commands use native `cmd.exe` / PowerShell; the integrated terminal uses Windows ConPTY and defaults to PowerShell (Git Bash `SHELL` values are ignored for the integrated terminal).
- `leveler serve` runs a per-user local runtime daemon backed by a Named Pipe; `leveler runtime stop` requests a clean exit and cleans up its process tree.
- Background tasks are owned by the Execution Host and its Job Object. On crash or forced termination, unfinished tasks are reported as `unknown` and are never replayed automatically.
- Known limit: in ConPTY, Ctrl+C cancels the current PowerShell input line, but a Ctrl+C control event that interrupts an already-running native command is not yet verified.

## Desktop and tools

- Desktop (Electron) supports native windows, menus, keyboard shortcuts, folder chooser, Explorer open/reveal, multi-window shared Runtime, high DPI, and the built-in ConPTY terminal.
- Directory/file “Open in app” uses Windows candidates (Explorer, VS Code, Cursor, Zed, Sublime Text); only installed candidates are listed.
- MCP stdio servers launched through `.cmd` / `.bat` wrappers or PATHEXT commands (`npx`, etc.) are resolved through `cmd.exe /d /s /c` with Windows argument quoting.
- Browser discovery recognizes installed Edge and system browser paths; unsigned/unknown system signature state is reported as `unknown`.
- Computer Use builds on Windows with the YAML/script backend (the optional Rego evaluator is disabled on Windows); real screen capture/coordinate automation has not been qualified in this round.

## Permissions and sandbox

The three permission modes (`request-approval`, `assisted`, `full-access`) follow the same product contract as other platforms. Workspace write confinement on Windows uses a Low-Integrity/Job Object launcher (`leveler-confine.exe`) and capability-relative file access. Per-command network denial is rejected on Windows when the backend cannot enforce it (fail-closed). Running as a pure standard user (without Administrators group membership) was not available on the qualification machine and remains unverified.

## Packaging, installation and limitations

- The Windows Desktop RC packaging script bundles the Runtime, confinement helper and VC runtime beside the app and can produce an NSIS per-user installer. Offline packaging may pass `--electron-zip-dir` or `LEVELER_ELECTRON_ZIP_DIR` pointing at a previously verified official-cache Electron zip with the exact expected filename; the default online path still downloads and verifies `SHASUMS256.txt`.
- The NSIS installer/uninstaller was not executed in the qualification environment because it writes per-user registry/Start Menu state; upgrade/uninstall data-preservation is not verified. Builds are unsigned (no Authenticode certificate).
- Known limitations: SQLite state paths beyond `MAX_PATH` when global long paths are disabled; full approval/tool/diff Desktop development journey and full TUI/worker cross-client journeys are only partially covered; PowerShell 7 was unavailable on the qualification machine; MCP child process-tree cleanup after abnormal Runtime termination is not yet verified.
