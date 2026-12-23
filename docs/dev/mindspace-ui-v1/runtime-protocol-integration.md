# 原生窗口、IPC 与 Typed Protocol 集成

## Main Process Window Manager（`src/main.cjs`）

- `ensureBridge()` 只创建一个 `Bridge(runtimeBinary())`；事件/连接状态通过 `broadcastFrame` 同时发给 Chat 与 MindSpace；不启动第二个 Runtime Host、Capture、Dream 或 Scheduler。
- `openChatWindow()`/`openMainWindow({settings})` 复用已有 Chat（restore/show/focus），无则重建；`openMindspaceWindow()` 复用已有 MindSpace，否则创建独立 BrowserWindow（默认 1600×960 上限/主屏 90%，minWidth 960/minHeight 600，macOS `hiddenInset`，Windows/Linux 可移植配置）。
- MindSpace 窗口：`sandbox:true, contextIsolation:true, nodeIntegration:false, webSecurity:true`，独立 `preload-mindspace.cjs`；`setWindowOpenHandler deny`、`will-navigate preventDefault`、`will-attach-webview preventDefault`。
- `mindspaceSessionFile`（`userData/mindspace-session.json`）保存聊天窗口发布的最近 session id（模式 0600，安全字符集/长度校验）；`setMindspaceSession` 推送 `desktop:mindspace-session-changed` 给 MindSpace；`loadMindspaceSession` 在启动/菜单/重启后供 MindSpace 恢复。
- `mindspaceWindowFile`（`userData/mindspace-window.json`）保存/恢复窗口 bounds；resize/move 去抖 280ms 并 close 时立即保存；忽略最小化/全屏；校验可见区域。
- 退出流程：`before-quit` → `requestQuit()` 顺序执行 `inspectChatQuit`（Chat 是否运行任务）与 `inspectMindspaceQuit`（MindSpace 未保存草稿数）；有任一风险显示确认框，取消保持两窗口，确认设置 `quitApproved` 并关闭终端/IPC/Bridge 后退出；无窗口时直接允许退出，避免死锁。标题/菜单提供 `CommandOrControl+Shift+M` 与 `CommandOrControl+Shift+O` 及 mac Dock `activate` 恢复主窗口。

## Preload 边界（最小权限）

`preload-mindspace.cjs` 仅暴露：
- `platform`
- `deliver(envelope)` → `desktop:mindspace-deliver`
- `getSession()` / `getConnection()` / `reconnect()`
- `chooseAsset()` → `desktop:mindspace-window-asset`（仅主进程对话框选择文件路径+名称）
- `openExternal(url)` → `desktop:mindspace-open-external`（仅 http/https、禁 userinfo）
- `openMainWindow({settings})` → `desktop:mindspace-open-main`（严格键校验）
- `onEvent(callback)`（`desktop:event`）、`onSession(callback)`、`onQuitInspect(callback)`、`quitInspectResult(payload)`

Chat preload 仅新增 `openMindspace()`、`mindspaceSetSession(id)`、`lastSession()` 三个窄入口；MindSpace preload 不暴露文件系统/终端/浏览器/provider/配置/arbitrary invoke。

## IPC 授权与输入校验

- Chat IPC 由既有 `authorize(event)` 限定 `window.webContents` 主 frame `leveler-desktop://desktop/`。
- MindSpace IPC 由 `authorizeMindspace(event)` 限定活动 `mindspaceWindow` 主 frame URL `leveler-desktop://desktop/mindspace.html`。
- `validateMindspaceEnvelope(envelope)`（`security.cjs`）：校验 command_id/session_id/issued_at/command 类型与字段白名单、`validMindspaceCommand`（长度/ID/hash/整数边界/枚举/字段 key 精确性）、`command.session_id === envelope.session_id`、`expected_version` null/undefined；`desktop:mindspace-deliver` 再校验 `envelope.session_id === mindspaceSessionId`，否则拒绝。Bridge 结果统一包装 `{ok:true}`/`{ok:false,error:{message,kind}}`，不泄漏内部堆栈。
- 协议静态 allowlist 增加 `mindspace.html`、`mindspace-window.mjs`、`vendor/codemirror6.mjs`、`mindspace/*.mjs`；PDF.js 仅提供本地 `pdfjs-dist/build/pdf.mjs`、`pdf.worker.mjs` 及 cmaps/standard_fonts/wasm/iccs 文件名白名单 + realpath containment；未知协议路径 404。
- `mindspace.html` CSP：`default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; worker-src 'self'; object-src 'none'; base-uri 'none'; form-action 'none'; frame-src 'none'`。不加载远程脚本/字体/连接；`data:` 用于 Runtime 返回的受控资料原图；`style-src 'unsafe-inline'` 仅因现有 `ui.mjs`/PDF canvas/拖动平移通过 CSSOM 设置动态位置与尺寸，未注入模型 HTML。

## MindSpace 窗口会话与命令流

- `mindspace-window.mjs` 启动：`getSession` + `getConnection` → `applyTheme` → `workspace.open()/render(host)/onConnection()`；监听事件、session、quit inspect、storage 主题变化、beforeunload flush。
- `deliver(command)`：要求 sessionId 存在，使用 `commandEnvelope(sessionId, command, 0)` 生成同一 command 信封（非 versioned MindSpace 命令 `expected_version:null`），`api.deliver`；失败抛错给 workspace 的查询/操作错误路径。
- 查询：`sendQuery` 生成 `query_id`（crypto.randomUUID），15s 超时；事件按 query_id 关联。操作：`sendAction` 30s 超时，超时/送达失败标记“结果未知，不自动重放，请确认后手动重试”，由用户显式再次触发；状态刷新。
- 命令类型覆盖：`query_mind_space`、`list_mind_space_nodes`、`read_mind_space_node`、`read_mind_space_revision`、`search_mind_space`、`query_mind_space_graph`、`list/read/decide/commit/reassess_mind_space_proposal`、`list/read/decide/reassess_mind_space_issue`、`create/update/restore_mind_space_note`、`list/read/search/import/retry/extract/forget/propose_mind_space_asset`、`request/consent/cancel_mind_space_visual_analysis`、`query_mind_space_health/backups/usage/cutover`、`create_mind_space_backup`、`verify_mind_space_backup`、`preview/apply_mind_space_restore`、`apply_mind_space_cutover`、`set_mind_space_auto_commit`、`preview/apply_mind_space_layout_migration` 等（均由 `validMindspaceCommand` 白名单校验）。
- 事件：窗口把 Runtime 事件同时转发给 `knowledge.consumeEvent`（维护嵌入）与 `workspace.consumeEvent`（工作区查询/操作/视觉更新等）；两者独立匹配自己的 query_id，忽略无关事件。
- 断线/重连：连接状态帧广播两窗口；MindSpace banner 显示断线；重连成功 `onConnection` 刷新状态、非 dirty 笔记/资料/图谱/审核；两窗口收敛；未知结果显式重试门禁（不自动重放）。

## 存储与主题

- UI 持久化详见 [information-architecture.md](information-architecture.md)。主题通过 `codeleveler.settings.v1` 共享，MindSpace 监听 `storage` 同步，Chat 同样监听并 `applyTheme`。两窗口 local UI 不直接访问 SQLite/Vault 路径。

## 与 R5 Final 的接口同步点

- 本分支未修改 Rust protocol/authority；若 R5 Final 后续改变 MindSpace 命令 schema 或 `knowledge.mjs` 内部，需要合入后重跑 `npm run build/test/typecheck/lint`、store 单测与 `scripts/mindspace-ui-v1.mjs` 并复核 `security.cjs` 白名单。
