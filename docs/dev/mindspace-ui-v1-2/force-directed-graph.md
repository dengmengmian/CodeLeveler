# Force-Directed Graph

## 结论

R4 已将旧静态矩形/随机布局替换为正式运行时的确定性力导向知识图谱：节点与边来自 Runtime typed projection 的真实 Node/Relation/Wikilink/Source 语义，不伪造重要性分数；交互覆盖悬停邻居/提示/淡化、点击选中并更新 Inspector、双击打开、滚轮缩放 0.25–4、拖背景平移、拖节点、搜索、全局/局部、筛选、颜色组、标签模式、力学参数、减少动效、键盘焦点与设置持久化。10k 数据通过有界投影与降级参见 [graph-performance.md](graph-performance.md)。

## 实现

- **数据**：`graph-view.mjs` 消费 R3 projection 的 nodes/edges（relation / wikilink / source）；缺失 Wikilink 按缺失语义处理，不制造节点；颜色按文件夹分组；边类型/节点类型过滤由同一 projection 字段驱动。
- **布局**：确定性种子初始化 + 斥力/碰撞/弹簧/重力迭代；小图（≤160 节点且未减少动效）短 rAF 收敛，大图或减少动效同步安定，写 `data-settled=true` 供验收/测试等待，避免持续动画影响输入。图谱不随 5s 轮询重建，避免交互位置被重置。
- **悬停**：节点 hover 显示 tooltip（标题/类型/路径）、一阶邻居高亮，其他节点 `.ms-dim` 淡化，相关边激活，标签在悬停/选中/搜索时显现；默认标签隐藏（`labelOpacity=0`）。
- **缩放/平移/拖拽**：滚轮缩放 clamp 0.25–4；背景拖动平移；拖动节点只更新布局位置不打开笔记；拖拽/缩放通过 pointer 事件与坐标换算，节点使用圆形 `.ms-gnode-shape` 命中。
- **点击/键盘**：单击选中节点并更新 Inspector；双击或短间隔二次点击打开笔记；Space 选中、Enter 打开、Esc 清除；方向键在节点间移动焦点；画布具有 aria-label。搜索标记 `.ms-match` 并淡化其他节点；局部图谱围绕焦点与一阶邻居构建。
- **设置**：右上齿轮折叠面板包含边类型/节点类型筛选、按文件夹颜色组、标签 auto/always/none、charge/linkDistance/gravity 滑块、减少动效、重置/重新布局；持久化 localStorage `codeleveler.mindspace.graph.settings.v2`。
- **可访问性与生命周期**：ResizeObserver 适配窗口；`destroy()` 取消 rAF/observer 并移除监听；reduced motion 关闭仿真动画直接安定；键盘焦点样式与图例可见。

## 真实 Electron 证据

| Check | 观察 |
| --- | --- |
| `graph_renders_real_nodes_edges_with_labels_hidden_by_default` | 9 节点 2 边；默认 labelOpacity=0；settled=true；画布 aria-label |
| `graph_hover_shows_tooltip_neighbors_dims_others_and_labels` | tooltip 显示标题/类型/路径；hovered=1，dim=8，labelOpacity=1 |
| `graph_click_selects_node_and_updates_inspector` | 选中 id 正确并更新 Inspector |
| `graph_wheel_zoom_changes_camera_within_bounds` | 0.75 → 1.25 |
| `graph_node_drag_moves_position_without_opening_note` | transform 位置变化、未误打开笔记 |
| `graph_background_drag_pans_camera` | camera translate 改变 |
| `graph_search_marks_matches_and_dims_others` | match=1，dim=7 |
| `graph_settings_toggle_color_groups_and_label_mode_and_persist` | colored=9、legend=4、labels=always；持久化设置字段正确 |
| `graph_settings_filter_and_reduced_motion_settle_without_animation` | 过滤后 wikilink 边 0；settled=true |
| `graph_keyboard_space_selects_and_enter_opens_note` | 键盘选择生效 |
| `local_graph_shows_focus_and_first_degree_neighbors` | 局部图谱 1 节点 0 边（该节点无邻接） |
| `graph_double_click_opens_node_note` | 打开目标笔记 |
| 10k：`graph10k_ui_bounded_and_degraded`、`..._filter_usable`、`..._search_filters_nodes`、`..._node_select_updates_inspector`、`..._node_jump_opens_note`、`..._local_graph_bounded`、`..._dom_bounded_across_toggles` | 大图投影、降级、筛选、搜索、跳转、局部与 DOM 有界均 PASS |

## 限制

- 10k 全量同屏不是本轮渲染目标；使用 Runtime 有界 240 节点 / 480 边投影，并明确显示 `显示 240 / 共 10000 个节点 ... 大图已简化`。搜索/筛选在已加载有界投影范围内生效。
- 未引入 WebGL/Canvas/Worker 全量布局；当前 SVG 有界 DOM 经 10k 验收满足预算（见性能报告）。
- 未虚构节点重要性/中心性指标。
