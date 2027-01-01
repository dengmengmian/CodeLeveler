# Windows

CodeLeveler 在 Windows x86_64（Windows 10/11）上原生运行，不需要 WSL，Git Bash 仅为可选项。以下内容基于真实非提升 Windows 11 机器上的验证结果，并区分已验证能力与已知限制。

## 环境要求

- Windows 10/11 x86_64；PowerShell 5.1 或 PowerShell 7（`pwsh`）；从源码构建需要 MSVC C++ 工具链。
- `leveler.exe`、`leveler-confine.exe` 与 `leveler-computer-use.exe` 需在同一目录；打包版还包含 `vcruntime140.dll`。
- Desktop 源码构建使用 `products/codeleveler/desktop` 下的 Node.js 24 与 Electron 44。
- 长路径：Runtime 状态/日志/结算/检查点的原子替换使用 `\\?\` 扩展路径；但 SQLite 会话数据库受 Windows 长路径开关影响，关闭 `LongPathsEnabled` 时请保持状态目录较短。

## 构建与运行

```powershell
cargo build -p leveler-cli --bin leveler
cargo test -p leveler-execution --lib --locked
.\dev.cmd fmt-check
.\dev.cmd arch
.\dev.cmd catalog validate
```

`dev.cmd` 是仓库开发工具链的 Windows 入口。`dev.cmd fmt-check` 通过分批调用 rustfmt 检查全部 workspace 包（直接运行 `cargo fmt --all -- --check` 可能触发 Windows 命令行长度限制）。

## Shell、终端与后台任务

- 命令使用原生 `cmd.exe` / PowerShell；集成终端基于 Windows ConPTY，默认使用 PowerShell（忽略 Git Bash 设置的 `SHELL`）。
- `leveler serve` 在当前用户会话中运行本地 Runtime 守护进程，使用仅当前用户可访问的 Named Pipe；`leveler runtime stop` 请求干净退出并回收进程树。
- 后台任务由 Execution Host 与 Job Object 持有；崩溃或被强制终止后未完成任务显示为 `unknown`，不会自动重放。
- 已知限制：ConPTY 中 Ctrl+C 可取消 PowerShell 当前输入行，但中断正在执行的原生命令的控制台信号尚未验证。

## Desktop 与工具

- Desktop（Electron）已验证原生窗口、菜单、快捷键、目录选择、Explorer 打开/定位、多窗口共享 Runtime、高 DPI 与内置 ConPTY 终端。
- “在应用中打开”使用 Windows 候选（Explorer、VS Code、Cursor、Zed、Sublime Text），仅列出已安装项。
- MCP stdio 服务器支持 `.cmd` / `.bat` 包装与 PATHEXT（如 `npx`），经由 `cmd.exe /d /s /c` 与 Windows 参数引号规则启动。
- Browser 发现可识别已安装的 Edge 与系统浏览器路径；无签名/未知系统浏览器签名状态报告为 `unknown`。
- Computer Use 在 Windows 上以 YAML/script 后端构建（Windows 关闭可选 Rego 评估器）；真实屏幕截图/坐标自动化本轮未验收。

## 权限与 Sandbox

`request-approval`、`assisted`、`full-access` 三档权限遵循同一产品契约。Windows 工作区写隔离通过 Low-Integrity/Job Object 启动器（`leveler-confine.exe`）与 workspace capability 相对路径访问实现。后端无法强制时，按命令拒绝网络访问会明确失败（fail-closed）。纯标准用户（不属于 Administrators 组）场景在本机不可用，仍为未验证。

## 打包、安装与限制

- Windows Desktop RC 打包脚本将 Runtime、隔离启动器与 VC 运行库随应用打包，并可生成 NSIS 当前用户安装包。离线打包可通过 `--electron-zip-dir` 或 `LEVELER_ELECTRON_ZIP_DIR` 指向已由官方校验流程缓存且文件名精确匹配的 Electron zip；默认在线路径仍下载并校验 `SHASUMS256.txt`。
- NSIS 安装/卸载器未在验收环境执行（会写真实用户注册表/开始菜单），升级/卸载数据保留未验证；构建未签名（无 Authenticode 证书）。
- 已知限制：关闭全局长路径时超过 `MAX_PATH` 的 SQLite 状态路径；Desktop 完整审批/工具/Diff 开发旅程与 TUI/跨客户端旅程仅部分覆盖；验收机无 PowerShell 7；MCP 子进程在 Runtime 异常终止后的进程树回收未验证。
