# 操作归属与 Action Inventory

## 区域职责（修改后）

| 区域 | 负责 | 不负责 |
| --- | --- | --- |
| 最左 Rail | 主窗口切换、工作区/首页、图谱、审核、主题、设置与维护 | 文件操作、正文编辑 |
| Explorer | 文件/资产选择、目录展开、搜索、新建笔记/导入资料、最近使用 | 一级模式切换、审核入口（由 Rail 负责） |
| Tabs | 切换/关闭/新建笔记 Tab、dirty 圆点 | 编辑/保存 |
| 中央 Toolbar | 返回/前进、面包屑、当前文档主要动作：编辑/保存修改/完成、搜索、Inspector toggle | 低频资料维护、对来源照、图谱 scope |
| 内容区 | 笔记正文/CodeMirror、PDF/图片/提取内容、图谱画布、审核列表/详情、维护内容 | 跨区域重复入口 |
| Inspector | 当前笔记/资料/图谱的关联、来源、历史、资产提案生成、OCR 定位 | 首页/审核/维护无上下文时自动收起 |
| 审核视图 | Approve/Reject/Defer/Resume/Commit/Reassess、Attention 处置 | 在正文中强制弹窗 |
| 设置维护 | Token/Cost、Backup/Restore、Cutover/Rollback、Health/Watcher、布局设置 | 占用日常编辑导航 |

## 被删除/移动/合并的操作

| 操作 | 原位置 | 为什么重复/不必要 | 现位置 | 快捷键 | 可访问性 | 真实验证 |
| --- | --- | --- | --- | --- | --- | --- |
| 开始编辑（空笔记） | 笔记正文空态 | 顶部工具栏已有“编辑” | 删除；空态提示使用工具栏编辑 | `⌘E` | 无新增焦点 | acceptance 阅读/编辑流程 |
| 对照来源 | 笔记顶部工具栏 | 来源/原件入口在 Inspector 来源 tab；任务书允许二者之一 | Inspector 来源 `打开原件并对照` + 正文 Wikilink + 审核证据 `打开原件` | 无 | 原生 button | `source_compare_in_inspector`、`source_deep_link_opens_pdf` |
| 知识首页（Explorer 行） | Explorer 顶部 | Rail 工作区/首页已有 | Rail MindSpace 工作区 + home Tab | 点击 | 原生 button | `explorer_navigation_duplicates_removed` |
| 待确认建议（Explorer 组织行） | Explorer 底部 | Rail 审核图标 + badge 已有 | Rail 待确认建议 | 点击 | 原生 button + badge aria | 同上 + `review_*` |
| 首页快捷五按钮 | 首页概览卡 | 与 Explorer 新建/导入、Rail 图谱/审核/维护重复 | 删除；空 Vault 保留一个 `新建笔记` 主按钮 | 各自 rail 路径 | 空态 button | `edge_empty_vault_home` |
| 后端与位置卡 | 首页 | 技术路径/Watcher 细节不应占据日常首页 | 维护 → 健康与设置/备份切换；首页仅保留相关错误 banner | 无 | 无 | `edge_*`、`r51_*` |
| 重新解析 | 资料头部常驻按钮 | 低频操作，阅读区优先 | 资料头部 `更多` 菜单 | 无 | native `details/summary` + menuitem | closure 外部原件缺失/重新解析路径 |
| 授权提取内容 | 资料头部常驻按钮（外部引用） | 仅外部未授权时需要的低频安全动作 | `更多` 菜单（条件显示） | 无 | menuitem | `edge_external_unauthorized` / `edge_external_authorized_extract` |
| 遗忘资料 | 资料头部常驻 danger 按钮 | 低频破坏性操作，避免误触；仍保留确认框 | `更多` 菜单 danger 项 + 确认框 | 无 | menuitem | `edge_forget_asset` |
| 生成知识提案 | 资料底部常驻卡片（含输入框/说明） | 与 Inspector 上下文操作重复、占正文尾部 | Inspector 关联 tab：可选聚焦输入 + `生成提案` | 无 | 原生 input/button | `asset_proposal_requested`、closure review 流程 |
| 对照视图：开/关 | 全局工具栏 | 阅读器工具栏是当前资料操作唯一归属；默认应专注原件 | 阅读器工具栏 `对照/收起对照` toggle（PDF/图片） | 无 | button `aria-pressed` | `pdf_default_focus...`、`pdf_original_extracted_comparison`、图片 OCR |
| 资料内重复标题/说明/相关节点 | DOCX/TXT 内容开头与尾部 | 头部资料标题与 Inspector 关联已表达 | 删除内层 eyebrow/H1/说明/相关列表；保留 `提取内容视图` chip | 无 | 无 | `docx_extracted_content_view`、`txt_*` |
| 图谱全局图谱按钮（Inspector） | Inspector 关联底部 | Rail 图谱入口固定存在，Inspector 只负责定位 | 保留 `在图谱中定位`，删除 `全局图谱` | 点击 | 原生 button | `inspector_local_graph_entry` |
| 图谱常驻帮助文字 | 画布 footer 左侧 | 占据视觉与读屏噪音 | footer `?` 展开帮助 popover（默认收起） | 点击/Enter/Space | native details | 最终视觉截图 + 键盘交互 |
| 审核详情 `刷新` | 审核详情头部 | 列表点击/动作事件已重读详情，无需重复按钮 | 删除；重新选择行/动作后自动刷新 | 无 | 无 | closure/acceptance review actions |
| 审核筛选 chips | 审核左列 | 7 个常驻 chip 视觉噪音 | 原生 `<select>`（保留状态/全部选项） | 原生 select 键盘 | native select | 最终截图 + closure review 流程 |
| 审核技术信息网格 | 审核/Attention 详情默认区域 | 默认过度展示 ID/hash/actor 等技术字段 | `<details>技术信息</details>` 折叠；标题/状态/风险/Diff/证据保持可见 | Enter/Space 展开 | native details | `review_diff_and_evidence`、closure |
| 维护顶部刷新 | 设置与维护头部 | 与嵌入卡片自身预检/刷新重复 | 删除；各卡保留自身 `重新预检`/`刷新用量`/`运行体检` | 无 | 原生 buttons | `r51_*`、closure backup/cutover |
| 状态栏技术标签/重复统计 | 底部状态栏 | 与 Chrome/工具栏/图谱统计重复 | 仅保留当前文档类型 + 保存/可用状态 + 离线警告 | 无 | 文本 | 视觉截图 |
| Chrome 版本/技术徽标 | 顶栏右 | 无用户决策价值 | 仅保留连接点 + Runtime 已连接/未连接 | 无 | 文本 | 视觉截图 |
| 资料内部技术元数据 | 阅读器头部/结果行 | 过多 hash/parser/run/null 信息 | Inspector 历史 tab 中按需查看；结果保留 `model_derived` 与必要时间 | 无 | inspector tabs | 图片/PDF 截图 + OCR checks |

## 保留主入口（未删除）

- 编辑器：顶部 `编辑` / `保存修改` / `完成` + `⌘E` / `⌘S`；格式栏 B/H/[[ ]]/`code`。
- 资料阅读：PDF 页码、上一页/下一页、缩放、适应宽度、对照 toggle；图片缩放/适应/拖动；TXT 搜索；OCR/视觉 consent 与结果；`更多` 低频动作。
- 图谱：Rail 固定入口、全局/局部 segmented、关系类别/语义类型/节点类型 select、搜索、缩放/重置、节点选择/双击/Enter 打开、来源虚线/详情、帮助 popover。
- 审核：批准/拒绝/暂缓/恢复/提交应用/重新评估/保留人工版本/打开目标笔记；Attention 关闭/暂缓/忽略/重新打开/重新评估；所有决定仍通过 typed protocol + expected hash/revision 的 Authority。
- 维护：Token 与成本、备份创建/校验/恢复预检/应用、Cutover 启用/回滚、健康体检、自动提交、布局迁移、CodeLeveler 设置。
