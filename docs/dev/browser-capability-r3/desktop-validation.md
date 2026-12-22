# Desktop 真实验收

入口：真实 Electron 应用 + 真实 DesktopBridge/Runtime daemon + 真实 Chrome for Testing；隔离临时 `LEVELER_HOME`/用户数据目录；测试用本地 SSE Provider 仅用于非模型 UI 验收；使用最终 release 二进制 `a629b4da…`（`LEVELER_BINARY`）。

## 1. 浏览器环境管理（`r3-browser-environments.mjs`）

证据：`evidence/desktop/r3-browser-environments.json`；截图：

- `evidence/desktop/r3-browser-environments-zh-open.png`（中文，创建并打开/使用中状态）
- `evidence/desktop/r3-browser-environments-zh-full.png`（中文整页布局）
- `evidence/desktop/r3-browser-environments-delete-confirm.png`（删除数据二次确认）
- `evidence/desktop/r3-browser-environments-en.png`（英文标签与默认菜单）

验证项（全部 PASS）：

| 项 | 结果 |
| --- | --- |
| 空状态/默认临时环境显示 | PASS |
| 创建 Persistent Personal（headed）→ 写入 profiles.toml，稳定 id | PASS |
| 设为默认（default_environment=prof_… 持久化） | PASS |
| 编辑显示名 Personal → Personal QA，id 不变，数据保留 | PASS |
| Headed 打开（真实窗口）→ 使用中 → 关闭 → 未打开/Closed，marker/data 保留 | PASS |
| 创建 Business 并 Headless 打开/关闭 | PASS |
| 删除数据：二次确认、取消无变化、确认后 data 删除、配置与 owner marker 保留 | PASS |
| 移除配置：确认后配置删除/默认回退、磁盘数据保留 | PASS |
| 检测合成 legacy 项目 Profile（原位）→ 填名称启用为环境（Legacy 兼容标签）→ 移除配置后原文件未动 | PASS |
| 临时模式默认选择往返（headless/headed） | PASS |
| 640px 窄窗口溢出检查 doc/content/dialog scrollWidth 差 = 0 | PASS |
| 键盘焦点/Enter刷新 / Escape 关闭编辑 / 无障碍标签 | PASS |
| 中英文界面切换（Default environment/Temporary launch mode/New environment 等） | PASS |
| 重开设置后状态持久化，无残留浏览器进程，无 pageerror | PASS |

## 2. CLI + Desktop 跨进程 Profile 冲突（`r3-browser-conflict.mjs`）

证据：`evidence/desktop/r3-browser-conflict.json`（PASS）：

- Desktop UI 打开共享 Persistent Profile（headless）→ 真实 Chrome main PID 70922（验收运行），行状态“使用中”。
- 独立 CLI 进程执行 `leveler browser profiles open <id> --headless` → **exit 75**，stderr `browser profile is busy: another browser instance is already using this profile`。
- 冲突后 Desktop 浏览器 PID 保持存活（未被杀/未删 DevToolsActivePort），UI 仍显示使用中。
- Desktop 点击关闭浏览器 → 进程 0；随后 CLI 打开同一 Profile 成功（exit 0，headless opened and closed cleanly），0 残留。

## 3. 既有 UI/工程检查

- `npm run build`（语法与命令策略检查）通过；`npm test` 420/420 通过。
- R2 既有浏览器设置（`scripts/r2-browser-settings.mjs` 等）未改动核心接口；新区域在既有 Agent 浏览器设置下方追加。
- 未触碰真实用户 Profile/Cookie；临时 home 验收后删除。
