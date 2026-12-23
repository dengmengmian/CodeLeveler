# 重复控件与导航精简（UX-R2）

## 删除/合并清单与验证

| 场景 | 修改前重复入口 | 修改后唯一主入口 | 保留的合理第二路径 | 验证 |
| --- | --- | --- | --- | --- |
| 回到首页 | Rail 工作区 + Explorer 知识首页 + home Tab | Rail 工作区 / home Tab | 面包屑/Tab | `explorer_navigation_duplicates_removed`、视觉对照 |
| 待确认建议 | Rail 审核 badge + Explorer 组织行 + Inspector 提示 + 首页快捷 | Rail 审核（badge） | Inspector AI 建议为当前笔记上下文 | 同上 + `review_*` |
| 新建/导入 | Explorer 头部 + 首页快捷 + Explorer 空态 | Explorer 头部（空 Vault Home 空态保留新建笔记主按钮） | 空态 button | `edge_empty_vault_*` |
| 笔记编辑 | 顶部编辑 + 空态开始编辑 | 顶部编辑（`⌘E`） | 无 | `redundant_actions_removed`、空态视觉检查 |
| 来源对照 | 顶部工具栏对照来源 + Inspector 来源 + 正文 wikilink | Inspector 来源 tab `打开原件并对照` | 正文 Wikilink / 审核证据 `打开原件` / 图谱来源节点 | `source_compare_in_inspector`、`source_deep_link_opens_pdf`、`graph_source_node_opens_real_asset` |
| 图谱入口 | Rail 图谱 + Inspector 全局图谱 + Explorer 重复菜单 | Rail 图谱 | Inspector `在图谱中定位`（局部焦点） | `graph_rail_position`、`explorer_navigation_duplicates_removed` |
| 资料对照面板 | 顶部工具栏 toggle + 面板默认常开 | 阅读器工具栏 `对照` toggle（默认关） | 点击 Inspector OCR 结果自动打开并定位 | `pdf_default_focus_without_comparison_panel`、`image_default_focus_without_comparison_panel`、`edge_ocr_failure_state` |
| 资料低频操作 | 头部三按钮 + 底部提案卡 | `更多` 菜单（重解析/授权/遗忘）+ Inspector 生成提案 | 无（均在可达入口） | closure 外部授权/缺失/遗忘 + acceptance 提案 |
| 审核动作/筛选 | 详情刷新 + 7 个筛选 chips + 动作行 | 动作行单一状态按钮 + `<select>` 筛选 | 列表点击重新加载 | 视觉对照、closure review 流程 |
| 图谱帮助 | 常驻 footer 帮助文字 + Inspector 约定段落 | footer `?` 可展开帮助 + Inspector 选中上下文 | 画布 aria-label | 视觉对照 |
| 维护刷新 | 头部刷新 + 卡片内部预检/刷新 | 卡片内部动作 | Workspace 状态轮询/事件 | `r51_*`、closure backup/cutover |
| 检查 Inspector | 首页/审核/维护常驻空 Inspector | 仅笔记/资料/图谱文档上下文显示 | 工具栏 toggle + Esc | `workspace_shell_layout`、`workspace_three_column_layout`、`keyboard_escape_toggles_inspector` |

## 没有删除的能力

- 资料 `重新解析`、`授权提取内容`、`遗忘资料`、`生成知识提案` 均在 `更多` 菜单或 Inspector 中，并用真实 Electron 调用验证。
- 来源、Revision、OCR/视觉、图谱、AI Review、Token/Backup/Restore/Cutover/Health 全部保留；仅调整位置/默认展开状态。
- 所有删除/移位的按钮都保留原有命令与预期 hash/revision 契约；`⌘S`、`⌘E`、`⌘K`、`Esc`、`⌥←/→`、图谱 Enter/Space、details/summary select 仍可用。
