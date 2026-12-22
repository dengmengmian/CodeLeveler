# Desktop Knowledge Space

## 1. 入口与结构

- `index.html` 左侧一级导航新增 `#nav-knowledge`（知识空间），与自动化任务并列；`renderer.mjs` 通过 `openPage('knowledge')` 打开全页 `knowledge.mjs`，关闭时恢复会话。
- `knowledge.mjs` 是独立投影模块，依赖现有 `ui.mjs`/`markdown.mjs`/`renderer` 事件流；不直接访问 SQLite、Vault 或内部路径。
- 页面 Tab：总览 / 笔记 / 审批中心 / 待处理 / 知识图谱 / 设置与健康。
- 顶部有刷新按钮与 Space 选择器（当前授权 Space 列表来自宿主状态）；可选 Space 变化时重置选择/缓存并重新查询。
- 侧栏知识空间计数徽标来自 `query_mind_space` 状态（待确认提案 + 待处理事项）。

## 2. 各页能力

- **总览**：固定统计（总笔记/版本/关系/待确认/待应用/已应用/已拒绝/暂缓/冲突/事项）、后台整理状态（后端/布局/输出语言/Vault/Watcher 对账与自身写入忽略/捕获范围/Dream 最近/最近计划决策/错误/索引健康）、自动提交与策略历史、最近更新笔记；点击进入对应页/笔记。
- **笔记**：目录树（系统目录+自定义，含数量）、有界目录分页列表、去抖搜索（服务端 lexical index）、Markdown 安全预览、原始编辑器、新笔记对话框（目录/标题/文件名/正文）、历史版本读取与恢复（确认对话框）、来源/可信等级/Relation/Wikilink 展示、外部修改导致保存冲突时并排显示本地草稿与服务器当前版本并重新加载/基于最新继续，不覆盖。
- **审批中心**：过滤器、提案列表与详情（证据/可信等级/目标 Diff/事件）、批准/拒绝/暂缓/恢复/提交、Conflicted 动作（放弃建议/保留人工版本/重新创建受控提案）、提交后显示 Applied/冲突真实结果。
- **待处理**：defer/conflict 列表与过滤器、详情证据/来源/涉及节点/关联提案/审计历史、解决/暂缓/忽略/重开/重新评估。
- **图谱**：见 `graph-and-navigation.md`。
- **设置与健康**：见 `settings-and-health.md`。

## 3. 客户端状态与安全

- 请求均带 `query_id`，客户端按 `query_id` 只接受自己当前查询的回答；超时后清理 loading 并显示未知/错误，不伪造结果。
- 动作单飞（`actionPending`），结果由 `mind_space_action_finished` 关联结算；30s 超时进入 `unknown` 提示并要求人工确认，不自动重放。
- 重新评估（issue/proposal）是异步 accepted + 完成事件；UI 标记 pending 并依赖事件/查询恢复，不假设成功。
- 渲染统一使用安全 DOM helper/`renderMarkdown`；不会把笔记正文/Markdown 作为未转义 HTML 插入。
- `main.cjs` 资源白名单包含 `knowledge.mjs`；`security.cjs` 的 IPC allowed set 与字段/长度/哈希/ID 校验覆盖全部 MindSpace 命令，防止 renderer 构造越界 or 任意字段。
- 非模态提醒：仅当知识空间未打开且会话空闲时有待处理项时弹出信息 toast，每日最多一次（localStorage 日期键，不可用时仅本页不持久），不打断运行中 turn/goal，不使用确认模态。

## 4. 验证证据

- 真实 Electron 确定性验收 `desktop/scripts/r3-knowledge-fixture.mjs`：总览、笔记创建/编辑/版本恢复、外部编辑保存冲突、搜索、Wikilink 图谱与过滤、设置健康/布局迁移应用、`/remember` 路由、重载持久、真实 runtime SIGKILL 自动恢复、真实 bridge SIGKILL 重连恢复；`evidence/fixture-desktop/`。
- 真实 Electron Attention/冲突验收 `desktop/scripts/r3-attention-desktop.mjs`：`evidence/attention-desktop/`。
- 真实 Electron + 真实 Provider 验收 `desktop/scripts/r3-mindspace-real.mjs`：`evidence/desktop-real/`、`evidence/desktop-real-run-final.log`。
- Desktop 构建/测试：`npm run build` 与 421/421 Node 测试通过。
