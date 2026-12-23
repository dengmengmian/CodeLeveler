# Real Desktop Acceptance

## 状态：BLOCKED（环境依赖缺失，未执行）

- R5 未新增 Desktop 图形化 Backup/Cutover/Usage 面板；能力通过既有共享宿主/CLI 提供，Desktop 既有知识空间功能属 R3/R4/R4.1 继承面。
- 复跑真实 Electron 验收脚本需要 `products/codeleveler/desktop/node_modules`（playwright/electron）与打包运行依赖。本 R5 worktree 与本地 main 均无 `node_modules`（`npm install` 需网络下载 Electron；R5 未擅自安装/改动依赖与环境），因此 **未执行** R4.1/R5 Desktop E2E，未把 R4.1 历史日志冒充 R5 结果。
- 可读取的 R5 替代证据（不等同真实 Desktop）：
  - 共享 Runtime/Backend 行为：`mindspace_switch`、`mindspace_integration`、`mindspace_disabled`、`mindspace_fail_closed`、`mindspace_watcher` 等 7 test targets PASS；
  - Desktop 安全/协议未改（本 R5 未修改 Desktop 源码、protocol/schema 未变）；
  - CLI Backup/Restore/Cutover 全流程通过 `mindspace_r5_commands`。
- 未验证项：R3 Desktop 慢动作慢响应超时受控 E2E（R5 要求的 Desktop 超时注入）、Win/Linux Desktop、打包版安装、Desktop 上 Backup/Cutover/Usage 展示。

**Gate**：`REAL_DESKTOP_ACCEPTANCE = BLOCKED`（环境依赖缺失）；不宣称 Desktop 产品验收通过。
