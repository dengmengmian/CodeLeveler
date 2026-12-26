# CodeLeveler Bot System — UI v1 产品设计

状态：R4-1 设计交付（模拟数据原型，尚未实现为 Desktop 产品）
日期：2026-12-26

## 1. 产品定位

Bot 是一个**拥有长期身份、职责、共享知识、任务与自动化能力，能持续承担工作的 AI 成员**。用户打开 Bot 页面要能立刻回答：

1. 我有哪些 Bot，各自负责什么？
2. 现在谁在工作、在做什么？
3. 有什么需要我处理？
4. 最近交付了什么、是否可信？
5. 自动化何时运行、能访问什么、花了多少？
6. 我能否暂停、接管、修改或结束它？

因此 Bot 不是“高级设置页”、不是自动化配置表、不是 Runtime 调试台、不是只提供 Chat 的角色入口。内部 ID、session/run/attempt/event ID、CAS revision 默认不出现，只在必要详情/诊断中折叠显示。

## 2. 设计原则

| 原则 | 产品体现 |
| --- | --- |
| 唯一权威 | 所有状态来自 Bot Domain / Runtime 投影；UI 只显示或提交 typed command，不自行推断 Done，不维护独立 Bot DB |
| 复用既有系统 | Chat 复用现有会话渲染/Streaming/审批/Clarification/压缩/重连；审批复用 Approval 权威；文件/Diff 复用现有预览；模型复用 Provider Catalog；共享 MindSpace 不拆库 |
| 人是决策者 | 审批只展示真实 offered decisions；过期请求明确失效不可复活；授权/无人值守/Grant 必须显式人类选择，模型或“启用”按钮不隐式扩权 |
| 清晰优先 | 自然语言触发预设替代 cron/DSL；状态用用户语言，保留准确语义；错误突出下一步，不直接抛技术栈 |
| 克制 | 无装饰图表、无大数字仪表盘、无重复标题、无多层卡片；用列表、详情、行内操作和留白组织信息 |
| 跟随产品 | 使用 CodeLeveler Graphite 设计变量、浅/深色主题、现有侧栏/设置/聊天几何；新界面读取产品语言配置（zh/en） |
| 可信证据 | 任务只由 Host 验证证据或人工验收完成；Worker terminal、模型“完成了”、run Completed 都不等于 Task Done |
| 后台连续 | 窗口关闭不等于停止 Bot；产品明确区分窗口/Desktop/Runtime 生命周期，不宣称休眠或关机期间执行 |

## 3. 信息架构

```
CodeLeveler 侧栏
 ├── 知识空间（共享 MindSpace）
 ├── Bots（新增一级入口，带 Needs You 计数）
 └── 自动化任务（既有 Schedules，只读展示 Bot-linked schedule）

Bots 页面
 ├── Bot 列表栏（常驻/可收窄）
 │    ├── Needs You（统一待处理信箱）
 │    └── Bot 列表（按需要处理/工作中/其他排序）
 └── 主工作区
      ├── 空状态 / 首次创建
      ├── 选中的 Bot
      │    ├── Overview
      │    ├── Chat（Bot 主对话；也可承载 Worker/Run 会话上下文）
      │    ├── Tasks → Task 详情 → Worker 详情
      │    ├── Automations → Rule 详情 → Run 详情
      │    └── Settings
      └── Needs You 信箱（跨 Bot 聚合）
```

逻辑层级不机械做成一级 Tab：Worker 作为 Task 的执行成员展示；Run 历史位于对应 Automation 详情；Bot-linked schedule 保留在原有自动化任务页只读展示并跳回规则。

## 4. 关键页面设计

### 4.1 Bot 列表

每行展示：名称、一句职责、状态（工作中 / 空闲 / 已暂停 / 需要你 / 不可访问）、当前任务或最近活动、待处理数量、自动化启用概况。不展示内部 ID 或大量统计数字。首行 Needs You 入口独立于 Bot 列表。

### 4.2 Overview

只展示可行动事实：当前任务与 Worker、需要你处理的事项、最近完成、即将运行的自动化、暂停状态。直接操作：开始对话、创建任务、查看进度、处理审批、查看交付物、暂停/恢复。

### 4.3 Chat

复用现有 Chat 组件，不新建第二套消息渲染。明确区分：

- **Bot 主对话（Home Chat）**：`OpenChat` 打开/创建；历史列表只包含主对话会话。
- **Worker 会话**：从 Worker 详情进入，顶部显示 Worker 名称与所属 Task 的上下文横幅，不是 Bot 默认聊天。
- **Automation Run 会话**：从 Run 详情进入，顶部显示规则名与运行时间；绝不设为 Bot 默认聊天。

Chat 中显示：模型切换、权限模式 chip、附件/图片、工具调用折叠、思考折叠、流式回答、取消、压缩状态、审批/Clarification（复用底部 takeover 卡片）、断连与恢复。发送/停止遵守命令幂等与未确认状态提示。

### 4.4 Tasks 与 Workers

任务状态来自 `BotTaskState`，映射：

| 权威状态 | 中文 | English |
| --- | --- | --- |
| planned | 待开始 | Planned |
| working | 执行中 | Running |
| waiting | 等待你 | Waiting for you |
| needs_user | 需要你 | Needs you |
| blocked | 已阻塞 | Blocked |
| done | 已完成 | Done |
| failed | 已失败 | Failed |
| cancelling | 取消中 | Cancelling |
| cancelled | 已取消 | Cancelled |

任务详情包含：描述、验收条件（结构检查/人工检查）、执行进度、关联 Worker、交付物、失败原因、合法操作（继续、取消、接管、人工确认完成）。Worker 详情包含当前内容、真实运行状态、Workspace 类型与路径、分支/Worktree、交付物、执行结果、会话入口、继续/取消/接管；默认不自动 merge/push/删除工作成果。

Worker 状态：准备中、执行中、等待你、已完成、失败、取消、已中断、状态未知。

### 4.5 Automations

普通用户无需编写 JSON/cron。创建表单提供：

- 名称、任务指令
- 触发：手动 / 单次 / 每天 / 每周 / 自定义周期 / 内部事件 / 高级 Cron
- 授权范围：明确显示可访问 workspace、工具、Skills、MCP、MindSpace 前缀、权限模式
- 预算：时长、模型请求数、Token
- 显式无人值守授权（计划触发必须勾选，不默认勾选）与外部副作用授权
- 启用/暂停、手动触发、编辑、删除、运行历史、取消当前运行

创建页底部固定“执行摘要”：何时触发、将执行什么、可访问什么、允许哪些能力、预算、是否需要人工审批。**任何修改导致规则 revision 变化时，旧授权自动失效，必须重新授权。**

Bot-linked Schedule 在系统页只读显示“由 Bot 自动化管理”，提供“打开自动化”入口，不提供独立启用/编辑。

### 4.6 Needs You

统一聚合：等待人工审批、等待用户澄清、等待任务验收、等待接管/处理授权问题；每项关联 Bot、Task、Worker、Automation Run、Session。复用真实 Approval/Clarification 数据；历史失效/取消项明确标“已失效”，不可再次批准。若其他客户端已处理，通过事件同步为已解决，从可操作列表移除。

### 4.7 创建与设置

创建两步：身份（名称/职责/Workspace/模型）→ 能力与权限（默认请求批准、无 MindSpace 访问、显式工具/Skills/MCP 选择、确认创建）。

设置分区：基本（名称、职责、模型、Workspace）、SOUL、能力（Tools/Skills/MCP）、共享知识（MindSpace 读/写前缀）、权限（模式与警告）、高级/危险区（暂停、归档、删除）。只展示真实可配置字段：Worker 并发上限是 Host 常量（Bot 4 / Task 4 / 全局 8），只读展示，不伪装为 Bot 配置；自动化预算按规则配置，不在 Bot 设置里做全局假开关。

安全约束：

- 修改 Bot 配置不能自动获得 Full；选择 Full 必须显式确认并由 Host 校验。
- Bot 自身工具/模型不能修改配置、授权、审批或读取明文凭据。
- 无效配置不静默 fallback，显示明确校验错误。
- 默认 `knowledge_read = []`，不默认读取整个知识库；`*` 需显式选择并确认。
- 删除不删除 Workspace；有活跃 Worker/Run 时展示真实阻塞事实，建议先暂停/取消，不静默清理。

## 5. 视觉与交互

- 沿用 Graphite tokens（`--bg-base`、`--surface-*`、`--accent #4176e6`、语义色、圆角/阴影/字体）；不引入新色板或外部字体。
- 浅/深主题通过 `data-theme`；原型使用真实 token 对比。
- 层级：侧栏 → Bot 列表栏 → 主内容；主内容使用可滚动区域 + 固定头部/底部操作；避免嵌套卡片。
- 状态使用小圆点/文字标签而非大色块；弱化说明文字；主要动作每屏不超过 1–2 个强调按钮。
- 响应式：≥1280 三栏；<1180 收窄 Bot 栏；<960 主内容优先，Bot 列表可返回；无横向滚动。
- 键盘：Tab 顺序、Enter 发送/确认、Esc 关闭弹窗/取消编辑、焦点可见；弹窗焦点回收。
- 加载/空/错误/断线/冲突/权限拒绝均有具体文案和恢复动作；破坏性操作二次确认并显示对象名与影响。
- 语言：新 Bot 界面从产品语言配置读取 zh/en；所有标签、状态、日期、空状态可本地化；原型提供切换以校验布局。

## 6. 原型说明

`prototype.html` 为单文件交互原型，所有数据明确标注“演示数据”，不代表已实现能力。支持主题/语言切换、12 类流程与异常场景；真实 Electron 视觉验收在 R4-8 完成，原型截图不能替代。

## 7. 门禁输出

```
PRODUCT_DESIGN = COMPLETE
INTERACTIVE_PROTOTYPE = COMPLETE
R4_1_DESIGN_APPROVAL = PENDING
```