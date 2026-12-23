# AI 审核与关联上下文

## 审核中心（`reviews` Tab）

- 入口：Rail 审核图标（`aria-label` AI 审核）及 Inspector 待确认提示；不阻塞用户编辑，不在写笔记时强制弹全屏审核页。
- 模式：「AI 提案」与「待处理事项」segmented；列表筛选与计数来自 Runtime 查询（`list_mind_space_proposals`/`list_mind_space_issues`），无本地自造审批状态机。
- 提案筛选：待确认/已批准待应用/已应用/已拒绝/已暂缓/冲突/全部；待处理筛选：待处理/已暂缓/重新评估中/已解决/已忽略/全部。
- 详情面板（`read_mind_space_proposal`/issue）：显示提案类型/风险/目标/状态、Diff（新增/替换/删除/关系/状态变化等渲染）、证据 observation/source locator、来源原件按钮、目标笔记/关系目标打开按钮、冲突原因。
- 操作按钮由当前权威状态决定，调用既有类型化命令并带期望 hash/issue revision：
  - 待确认：批准（`decide_mind_space_proposal`）、拒绝、暂缓；
  - 已批准：提交应用（`commit_mind_space_proposal`）、拒绝；冲突：保留人工版本（不覆盖）、重新评估或打开目标；
  - 已暂缓：恢复后重新审阅；
  - 待处理事项：暂缓、重新评估、解决/忽略等按状态提供，调用 `decide_mind_space_issue`/`reassess_mind_space_issue`。
- 提交结果在 banner 显示并刷新状态/Explorer/Graph/当前笔记；非 MindSpace 后端显示“需要 MindSpace 后端”并链接到备份与切换。
- 验收：`asset_proposal_requested`、`review_center_pending_proposals`、`review_diff_and_evidence`、`proposal_approved_and_committed`、`semantic_relation_committed`、`v1-review-applied-light-1280.png`。拒绝/暂缓/恢复/问题状态 UI 已实现但本轮真实 Electron 自动化未逐项点击（继承 Runtime 协议测试与既有 R5 测试；列入验证缺口）。

## 关联上下文 Inspector

- 右侧可收起面板（窄屏覆盖层），按当前视图显示；顶部 tabs：关联 / 来源 / 历史。
- 笔记：AI 建议（相关提案/冲突提示，可点击打开审核详情）、语义关系（入/出、类型、active/status、来源数）、反向链接（来自真实图索引的 Wikilink 入链，不宣称全库无界扫描）、Wikilink 导航关系、来源证据、Revision 历史（可选中查看并恢复）。提供“在图谱中定位/局部图谱”。
- 资料：来源信息、关联知识、OCR/Vision 结果摘要、来源定位；图节点：节点/边/来源详情与打开动作。
- 所有交互读取权威投影，只提交类型化命令；不新增第二套审批/版本真源。
- 验收：`context_inspector` 相关检查通过：`graph_node_selection_inspector`、`source_deep_link_opens_pdf`、`v1-committed-note-source-1280.png`、`keyboard_escape_toggles_inspector`；Inspector 在 960px 紧凑下变为按需覆盖以保持正文优先。
