# Windows 真机后续清单（DEFERRED_BY_USER_DECISION）

用户明确决定：**Windows 后续单独进行真实 Windows 真机开发和验收**。本轮不执行 Windows 真机，不将其标为 PASS，也不让它阻塞 macOS/Linux 结论。当前状态：
- `WINDOWS_REAL_VALIDATION = DEFERRED_BY_USER_DECISION`
- `WINDOWS_OVERALL_CLOSURE = DEFERRED_BY_USER_DECISION`
- `WINDOWS_DEFERRED_PLAN = 已提供（本文）`

## 1. 当前 Windows 已实现能力（静态/代码现状，非真机结论）

| 项 | 现状 |
| --- | --- |
| 平台模块 | `capabilities/leveler-browser/src/platform.rs`：`windows_system(env)` 读取 Windows 元数据；`Registry`/命令字符串解析辅助代码（与 Linux/macOS 共用分类/去重/指纹/预设） |
| 身份/签名 | Windows Authenticode **当前未实现**：`evaluate_signature` 仅对 `C:\Windows\`、`Program Files`/`Program Files (x86)` 返回 `Unknown`，其他返回 `Unsigned`；无 Authenticode/SignatureInfo publisher 校验；候选信任仍按 Registered/Unverified 与预设处理 |
| 启动参数 | CDP 共享 `launch_args`：`--remote-debugging-port=0`、`--user-data-dir=<profile>`（Headless 加 `--headless=new`）、`--no-first-run`、`--no-default-browser-check`、`--disable-search-engine-choice-screen`、`--use-mock-keychain`；Windows 需真机核对不同产品参数兼容 |
| 进程树/生命周期 | `Cargo.toml` Windows 依赖 `process-wrap`（Job Object + kill-on-drop）；孤儿/后代回收依赖既有 JobObject 路径；Unix orphan guard 不跨平台（`#[cfg(unix)]`） |
| 锁/Profile | 共用 `fs2` Profile 独占锁（Windows 文件锁语义需真机验证）；managed 目录/owner marker/symlink 防逃逸共用；ACL 权限（0700 等价）当前未做 Windows ACL 映射 |
| 构建目标 | rustup 已安装 `x86_64-pc-windows-msvc`/`x86_64-pc-windows-gnu`（本轮未做真机/完整交叉构建结论） |
| 代码路径/平台分支 | 安装目录/Registry App Paths/App Paths/启动项解析需在 Windows 真机复核；macOS 本轮未改 Windows 分支逻辑 |

## 2. 真机环境与验收场景（可执行清单）

1. **环境身份**：Windows 10/11 x64 与 ARM64（若支持）；记录 OS build/版本、真实安装的 Chrome/Edge/Brave/Chromium（含版本/路径/签名/发布者）、隔离 `LEVELER_HOME`/`%LOCALAPPDATA%`/workspace/profile；禁止读取/修改用户正式 Profile/默认浏览器。
2. **Registry / App Paths / 自动发现**：
   - 场景：标准安装 Chrome/Edge/Brave；仅用户级安装；便携目录；未枚举第三方 Chromium；损坏/缺失 exe。
   - 预期：`leveler browser list --json` 只读返回候选（product/channel/version/path/source/trust/signature/publisher/identity_auto_trusted）；不启动浏览器；未枚举可用 Chromium 走开放候选；`auto_eligible` 与 product 优先级符合契约（Chrome/Edge/Chromium；Safari 不适用）；不把非浏览器 handler/未知 Bundle 误判。
3. **签名/信任**：当前 Authenticode 未实现 → 真机专项需明确产品策略（实现 Authenticode + publisher/预设信任，或定义受限自动信任范围）；测试有效签名/无效签名/被替换 exe/无签名；不得用文件名信任替代；确认替换检测与指纹失效。
4. **Profile 目录与用户权限**：
   - 场景：默认 managed 目录、自定义业务目录、legacy `state\projects\<project-key>\browser\profile`；含空格/中文/长路径（>260 或 long path 开启）、Unicode 文件名；目录 ACL/只读目录/权限拒绝。
   - 预期：managed 容器隔离、owner marker、拒绝 symlink/reparse point 逃逸（如有）；删除配置保留数据、delete-data 需确认、不删除 legacy/未知目录；持久 Profile 关闭后 Cookie/LS/IDB 保留；临时/ephemeral 清理。
5. **文件独占与并发**：两 CLI/Desktop/Server 进程同时打开同一 persistent Profile；预期第二者 `ProfileBusy` / exit 75、不杀 owner、不破坏 DevToolsActivePort/Profile；owner 崩溃（TerminateProcess）后文件锁释放、可复用；子 Agent 不得选择独占 persistent 环境。
6. **Headed / Headless 与启动**：临时/持久 × Headed/Headless 4 组合真实窗口/无窗口启动、`--headless=new` flag 核对、关闭后 0 残留；Headed↔Headless 10+10 轮切换保留登录态；Windows 无桌面会话（服务/远程）下 Headed 必须明确失败而非伪造窗口。
7. **工具/页面能力（CDP）**：navigate/snapshot/click/fill/type/press/select/scroll/screenshot/console/page_errors/network/headless/shutdown；真实表单/多 Tab/popup/new_tab/stale ref/关闭清理；Edge/Chrome/Brave 分别验证；通用开放候选（Brave）不得新增产品 enum/backend。
8. **多实例与进程树**：
   - 0/1/2/3 实例、多 Tab、父子/兄弟 scope、关闭/取消/崩溃/host 终止；记录 `Win32_Process` 进程数、CPU/Working Set/Private Bytes/句柄/连接/磁盘/残留。
   - 预期：每 scope 独立 ephemeral；崩溃只影响自身；关闭/Host TerminateProcess/JobObject 回收全部浏览器后代（unrelated 进程存活）；旧 ref 失效/重启新实例；无孤儿 `chrome.exe`/`msedge.exe`/`brave.exe`。
9. **恢复/Resume/多 Agent**：跨进程 `run --resume` 注入/环境/能力恢复、旧 tab 不伪造；MA01–MA10 场景（父/子、并发、两账号、popup、取消一子、Profile 冲突、一崩一续、browserless child、断开重连、同 Session 多轮切环境）；Server 单机隔离/两 Session/conflict/重连/正常与崩溃退出清理。
10. **权限**：Full/Auto/Restricted 在 Windows 的真实 NetworkScope/文件/命令/浏览器权限；Sandbox/JobObject 行为；Full 0 审批且不弱化所有权；Auto 高风险 ASK；Restricted 无法约束时明确 ASK/DENY/Unsupported；凭据/环境清理；外部内容 trust marker。
11. **Desktop**：Electron Windows 启动/连接真实 runtime；浏览器环境管理 UI（创建/更新/默认/模式/删除确认/legacy/i18n/键盘/焦点/溢出/高 DPI/窄窗/截图）；任务中关窗确认/取消后后台继续/浏览器退出恢复/daemon 清理；关闭后 0 残留。
12. **CLI / TUI / Server**：CLI profiles 全子命令与退出码（含路径拒绝、busy 75、delete-data rc2）；TUI 在允许真实 PTY/ConPTY 上的启动、任务、环境选择、cancel/steer/Esc queue/resume/清理；Server 命令行/HTTP/SSE/隔离/冲突/关闭与清理（单租户）。
13. **真实 Provider / 业务 / 稳定性**：GLM 主 + DeepSeek 次真实任务（表单/账号/订单/商店/草稿/多 Agent/取消未知/不支持能力）；服务端 oracle 与 False Completion；≥3 独立关键试验；性能 20+ 样本 breakdown；资源 footprint/WSS/句柄/连接；≥60 分钟有限 Soak（本地受控页、头/无头/多 Tab/popup/持久/headed/crash 周期）；0 未解决核心失败/重复提交/资源泄漏。
14. **最终合入 main 要求**：Windows 修复需同源共享 Runtime/Browser，仅在平台适配层解决 Windows 差异；不改 macOS/Linux 行为回归；完成 Windows 真机门禁（fmt/check/clippy/确定性 tests/arch/Desktop/Server/CLI/TUI/真实浏览器/Provider/Soak）；记录候选、提交、脱敏证据、清理、安装版不变，再安全合入本地 main；不得用 Mock/脚本冒充真机 Provider/浏览器。

## 3. 预期结果与失败判定

- 通过：以上真实 Windows 场景由独立证据验证，关键路径无 FAIL/PARTIAL；跨平台共享测试无回归；所有限制如实标注。
- 失败：Candidate/Authenticode 身份不可验证、Profile 冲突/破坏、Headed/进程树回收失败、JobObject 遗留浏览器进程、文件锁失效、Server/Desktop/CLI/TUI 不可用、真实 Provider/业务 oracle 失败、False Completion >0、资源泄漏、未清理临时 Profile/进程/浏览器副本。
- 当前不得宣称：Windows 真机 PASS、跨平台全浏览器覆盖完成、正式发布可用。
