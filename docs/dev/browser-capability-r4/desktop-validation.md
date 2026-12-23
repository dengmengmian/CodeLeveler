# Desktop 真实验收（Electron + DesktopBridge + 最终候选 Runtime）

最终候选 `1.0.30 (f564963bb263)` / `82c71f…`；真实 Electron 应用 + 真实 DesktopBridge/daemon（`LEVELER_BINARY` 指向最终 release，`ps` 核验 `leveler desktop-bridge` 与 `leveler --repo … serve` 进程）；隔离 `LEVELER_HOME`/HOME/用户数据目录/workspace；本地受控页面。证据：`evidence/desktop/desktop-environments.json`、`desktop-conflict.json`、`desktop-task.json`、`desktop-settings-perf.json` 及 8 张验收截图（`evidence/desktop/*.png`）。说明：环境/冲突脚本使用 test-only 本地 SSE provider 仅验证非模型 UI，不冒充真实模型；`r4-browser-task.mjs` 使用真实 GLM Provider 完成浏览器任务。

## 1. 环境管理 UI + 冲突（最终候选重跑）

- `r3-browser-environments.mjs`：PASS——empty/default 临时环境、创建 Persistent（headed）、default 持久化、改名 id 不变、Headed 真实窗口打开/关闭/「使用中」、Business Headless 打开/关闭、删除数据二次确认（取消/确认）、移除配置保留数据、legacy 原位检测/显式启用/原文件未动、临时模式往返、640px 窄窗溢出 0/0/0、键盘焦点/Enter 刷新/Escape、中文/英文标签、重开持久化、0 pageerror、0 残留进程。
- `r3-browser-conflict.mjs`：PASS——Desktop 打开共享 Persistent headless（真实 main PID）；独立 CLI `profiles open --headless` 退出 75 且 stderr `browser profile is busy…`；冲突后 Desktop browser PID 保持存活；Desktop 关闭后 CLI 成功打开并清理。
- 运行时身份：`#brand-version` 显示 v1.0.30；bridge/serve 进程命令行确认最终候选路径；连接状态 `connected`。

## 2. 真实 Provider 任务 + 浏览器退出恢复 + 任务中关闭 UI（`r4-browser-task.mjs`）

| 项 | 结果/事实 |
| --- | --- |
| 初始 ready / 设置计时 | 真实窗口 ready、brand v1.0.30、连接 connected；Desktop 设置打开（快捷键→Agent & skills 区域）**161 ms**（另一轮 181ms）；无 pageerror |
| 真实 Provider 任务1 | 真实 Electron 聊天输入 `open /form fill desktop-r4 Save SAVED`；模型 6 tools? 最终 SAVED；服务端 saves 仅 1 条 `desktop-r4`（UA HeadlessChrome）；1 browser main；DOM 消息快照正确 |
| 浏览器退出恢复 | SIGKILL 原 main pid 97983 → 进程消失；同 UI 会话下一 Turn 发 page-b `desktop-recover`；服务端恢复保存 1 条 `desktop-recover`；新 main pid 98237 与原不同；最终 SAVED |
| 任务进行中关闭 UI | 发送 slow-submit 任务（点击 Submit Once，POST 3s），mutation 到达 1 后关闭 BrowserWindow；Desktop 弹出退出确认 `退出 CodeLeveler？/ 当前正在运行的任务将会中断`（buttons 退出/取消）；测试选择 `取消(1)`；**app 进程仍存活、daemon 仍存活**；窗口关闭后任务在后台完成；随后重开同 profile/home 打开同 session（id cdc3ec9f…），DOM 最终出现 `DONE mutated desktop-close`；服务端 mutation 仍=1（无重复提交）；0 残留（脚本清理） |
| 关闭确认语义 | 关闭窗口触发退出确认，不会静默取消/强制退出；取消保留后台；若用户选择退出则按退出/中断路径（本轮未作为主验证路径）；关闭后无窗口的 app/daemon 持续至 idle，重开恢复同一 session 结果 |
| 清理/错误 | 脚本 finally 关闭连接/清理隔离进程与临时目录；exit 0；0 pageerror；screenshots：ready/task-saved/browser-recovered/ui-reopened |

## 3. 既有 UI/工程检查

- `npm run build` PASS（gen-command-policy check + JS syntax check）；`npm test` **420/420 PASS**。
- 未触碰真实用户 Profile/Cookie/系统默认浏览器；未改 Desktop 权限/安全模型；未新增浏览器面板/页（环境管理沿用既有区域）。
