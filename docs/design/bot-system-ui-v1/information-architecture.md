# 信息架构（IA）

## 1. 全局导航位置

现有 Desktop 侧栏的两个全局面板为“知识空间”“自动化任务”。UI v1 在两者之间新增一级入口 **Bots**，带 Needs You 数量徽标。

```
CodeLeveler
 ├─ 知识空间（MindSpace 原生窗口）
 ├─ Bots  ← 新增
 └─ 自动化任务（既有 Schedules；Bot-linked 只读 + 跳转）
```

不在 Bot 页面内重复“知识空间”“自动化任务”两个全局入口；Bot 只在自己的上下文里链接到对应对象。

## 2. 页面层级与归属

```
Bots Page
├─ Rail（左侧，260px；<1180 234px；<960 可切回列表）
│   ├─ Header: “Bots” + “新建 Bot”
│   ├─ Needs You 入口（总数，跨 Bot）
│   └─ Bot 列表行
│        ├─ 需要你 > 工作中 > 其它（默认排序；不展示内部 ID）
│        └─ 状态点 + 一行职责 + 当前/最近活动
└─ Canvas（右侧）
    ├─ Empty / First-run
    ├─ Bot 选中态
    │   ├─ Header：头像/名称/职责/状态 + 主操作（开始对话/暂停）+ Tabs
    │   ├─ Overview
    │   ├─ Chat
    │   │   ├─ Home Chat（主对话）
    │   │   ├─ Worker Context（从 Worker 详情进入）
    │   │   └─ Run Context（从 Automation Run 详情进入）
    │   ├─ Tasks
    │   │   ├─ List（搜索/筛选/新建）
    │   │   └─ Detail（验收/Worker/交付物/操作）
    │   │        └─ Worker Drawer（Worktree/结果/会话/接管等）
    │   ├─ Automations
    │   │   ├─ List（状态/下一次/最近运行）
    │   │   ├─ Detail（规则/授权/预算/计划归属/Run 历史）
    │   │   └─ Run Detail（触发来源/用量/会话/取消）
    │   └─ Settings（基本 / SOUL / 能力 / 知识 / 权限 / 危险区）
    └─ Needs You Inbox
        ├─ 类型筛选（全部/审批/提问/验收/会话）
        ├─ 列表（含历史失效）
        └─ 详情（上下文、决策、打开会话、同步状态）
```

## 3. 对象关系与唯一权威

| 对象 | 权威 | 界面归属 | 不做什么 |
| --- | --- | --- | --- |
| Bot 身份/配置/SOUL | Bot Domain Store | Bot Header/Settings | 不在 Renderer 维护副本权威 |
| Bot 主对话 Session | Runtime | Chat（Home） | 不把 Worker/Run Session 设为默认 Chat |
| BotTask | Bot Domain | Tasks | 不由 Worker terminal/模型文本推断 Done |
| Worker | Bot Domain 账本 + Runtime Session 执行 | Task 内成员 + Worker Drawer | 不做独立“Worker 管理中心” |
| Automation Rule | Bot Domain（含 revision/grant） | Bot > Automations | Schedules 页不成为第二编辑入口 |
| Automation Run | Bot Domain + Runtime 事实 | Rule 详情里的 Run 历史/详情 | 不把进度 100% 当成功 |
| Schedule | 现有 Scheduler | 全局自动化任务页只读展示 | 不绕过 Rule revision/grant 直接改 |
| Approval / Clarification | Runtime 审批权威 + Bot Interaction 投影 | Needs You + Chat takeover | 不新建第二审批状态机；不复活失效请求 |
| 共享 MindSpace | 现有 MindSpace + Principal/ACL | Settings 访问范围、知识窗口 | 不按 Bot 拆分物理知识库 |
| 交付文件 / Diff | Workspace 真实文件 + Host 校验 | Task 交付物 + 复用文件/Diff 组件 | 不复制代码浏览器；不自动 merge/push |

## 4. 导航状态

- 进入 Bots 默认选中上次选中的 Bot（本地 UI 偏好，不是业务事实）；上次 Bot 不可访问则回退列表。
- 在 Bot 内切换 Tab 保留当前 Bot。
- 从 Worker 打开会话：Chat Tab 激活并进入 Worker Context；返回按钮回到原 Task/Task 详情。
- 从 Run 打开会话：Chat Tab 激活并进入 Run Context；返回回到 Run 详情。
- 从 Needs You 打开会话：进入对应 Bot 的 Chat Context（Worker/Run/主会话）并保留 Needs You 返回栈。
- 窄窗口：Rail 作为全高覆盖层进入；选择 Bot 后收进左侧，Header 提供返回列表；不横向滚动。
- 断线：保留最后已确认数据并显示状态条；写操作禁用/提示；重连后按权威重拉，不盲目重放未确认动作。

## 5. 信息降噪规则

- 默认不显示：`bot_id`、`principal_id`、`session_id`、`run_id`、`attempt_id`、`event_id`、`revision`、`source_key`、文件 SHA-256 全串。
- 折叠在“详细信息/诊断”中：对象 ID、完整 SHA-256、规则 revision、事件 payload、原始错误。
- 列表只显示用户决策需要的 3–5 个字段；详情再补足证据。
- 不使用统计仪表盘卡片；Overview 以“当前焦点 + 下一步动作”为主。

## 6. 响应式断点

| 宽度 | 布局 |
| --- | --- |
| ≥1280 | 全局侧栏 + Bot Rail 260 + 主内容 |
| 1100–1279 | 全局侧栏（可折叠）+ Bot Rail 232 + 主内容 |
| 900–1099 | Bot Rail 收窄为 210；详情主列优先，低优先级信息换行 |
| <900 | 全局侧栏可折叠；Bot 进入主内容后隐藏 Rail，提供“返回 Bots”；Needs You 采用列表→详情单列 |
| <720 | 单列，表单全宽，Tabs 横向滚动不换行；底部操作栏固定 |