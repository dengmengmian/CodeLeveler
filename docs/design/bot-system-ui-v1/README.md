# Bot System UI v1 · R4-1 设计交付

状态：**设计待确认**（`R4_1_DESIGN_APPROVAL = PENDING`）。本目录不包含已实现的 Desktop 产品代码。

## 文件

| 文件 | 内容 |
| --- | --- |
| `product-design.md` | 产品定位、核心页面、视觉与交互原则、门禁输出 |
| `information-architecture.md` | 全局入口、Bot 内部 IA、对象权威、导航状态与响应式断点 |
| `user-flows.md` | 首次使用、Chat、任务/Worker、自动化、审批、设置、后台、异常与 12 场景覆盖 |
| `interaction-contracts.md` | 每个动作对应的权威命令/校验/错误/幂等/确认，以及状态映射与本地状态边界 |
| `screen-inventory.md` | S01–S22 页面/状态清单与默认隐藏字段 |
| `prototype.html` | 单文件可交互原型；全部数据为演示数据，不连接 Runtime/Store/Provider |
| `screenshots/` | 真实 Chromium 渲染的原型截图（不是产品 Electron 验收） |
| `prototype.sha256` / `screenshots/SHA256SUMS.txt` | 原型与截图哈希 |

## 打开原型

直接双击或在浏览器打开 `prototype.html`（`file://` 即可，无外部依赖）。

顶部演示条明确标注 **“交互原型 · 全部为演示数据”**，提供：

- 场景选择：正常 / 首次使用（无 Bot）/ Needs You 空状态 / Runtime 断线 / 失效审批 / 预算耗尽 / 页面错误
- 浅色/深色切换
- 中文/英文切换（验证语言配置布局）
- 重置

## 可操作流程

1. 创建 Bot（空状态或 Bot Rail“新建”）：两步身份/职责/工作区/模型 → 能力/权限/共享知识。
2. Overview：当前焦点、需要你处理、运行中 Worker、即将运行自动化、共享知识范围；暂停弹窗（保留/取消活动工作）与恢复。
3. Chat：主对话 / Worker 上下文 / Run 上下文切换；发送、流式、Stop、模型切换；审批/Clarification 卡片；断线禁用发送。
4. Tasks：新建任务与验收条件、筛选/搜索、详情、人工验收（必须勾选确认）、取消、继续、重新打开；交付物预览。
5. Worker Drawer：Workspace/Branch/结果/交付物；查看会话、继续、取消、接管/释放控制。
6. Needs You：审批/澄清/验收/失效项；Allow once/Deny、回答、打开会话、去任务验收、模拟另一客户端已处理。
7. Automations：新建（每日/每周/单次/周期/事件/高级 Cron）、显式无人值守+外部副作用授权、执行摘要、创建/编辑/删除、手动触发、取消运行、运行详情与预算耗尽、只读系统计划说明。
8. Settings：基本/SOUL/能力/共享知识/权限/危险区；保存、模拟版本冲突与载入最新、Full 显式确认、`*` 知识确认、Worker 并发只读上限、删除阻塞与允许删除。
9. 确认弹窗：二次确认、必选 checkbox、危险操作按钮；Esc 关闭。

原型不覆盖的实现细节（真实产品 R4-2 起）：真实协议/SSE/重连、真实权限校验、真实文件/Diff 组件、真实 Electron 布局验收、Windows/Linux 等。

## 截图索引

- `01-overview-light-zh.png`：Overview 正常
- `02-first-run-empty-zh.png`：首次使用空状态
- `03-create-bot-capabilities-zh.png`：创建 Bot 第二步
- `04-needs-you-approval-zh.png`：Needs You 审批详情
- `05-chat-worker-approval-zh.png`：Worker 上下文 Chat + 行内审批
- `06-tasks-workers-zh.png`：Tasks 列表/详情/Worker/证据
- `07-worker-drawer-zh.png`：Worker Drawer
- `08-deliverable-preview-zh.png`：交付物预览
- `09-automation-create-top-zh.png` / `10-automation-create-grant-preview-zh.png`：创建自动化
- `11-automation-detail-zh.png`：规则详情、授权、预算、系统计划、Run 历史
- `12-run-budget-exhausted-zh.png`：预算耗尽 Run 详情
- `13-settings-basic-zh.png` / `14-settings-permissions-zh.png` / `15-settings-knowledge-zh.png`：设置分区
- `16-needs-expired-zh.png`：失效审批不可操作
- `17-chat-offline-zh.png`：断线状态
- `18-needs-you-empty-zh.png`：Needs You 空状态
- `19-tasks-error-zh.png`：页面错误状态
- `20-overview-dark-zh.png`：深色主题
- `21-overview-english-light.png` / `22-tasks-english-light.png`：英文
- `23-overview-narrow-1024.png` / `24-tasks-narrow-1024.png`：1024px 窄窗口

## 原型验证（仅原型）

- Headless Chromium（本机 Playwright + 已安装 Chromium）真实点击验证：
  - flow1：31 项 PASS
  - flow2：21 项 PASS
  - `pageerror` / console error 为 0
- 证据：`docs/dev/bot-system-r4/evidence/prototype/flow1.log`、`flow2.log`
- 脚本：`docs/dev/bot-system-r4/scripts/prototype-flow{1,2}.mjs`
- 上述验证只证明原型交互与布局可运行，**不构成 Desktop / TUI / 真实 Runtime 验收**。

## 设计确认需要你决定的事项

1. 信息架构：全局侧栏新增 Bots 一级入口 + 页内 Bot Rail/Needs You，是否符合预期。
2. Overview / Tasks / Automations / Settings 的信息密度与布局。
3. 原型中的关键交互约定（人工验收必须勾选、计划授权不预勾选、Bot-linked schedule 只读、系统计划跳转、运行/任务完成分离）。
4. R4-0 两项前置修复方案（`automation-budget-audit.md`、`task-evidence-contract.md`）是否批准在 R4-2 前实施。

确认后才会进入 R4-2 至 R4-9 的协议、Desktop、TUI/CLI/Server 实现与真实产品验收。