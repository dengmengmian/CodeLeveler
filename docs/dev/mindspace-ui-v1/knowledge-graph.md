# 知识图谱

## 入口与导航

- 图谱入口固定在 Rail 的 MindSpace 图标下方（`aria-label^="知识图谱"`），点击打开 `graph` Tab；当前图谱视图时 Rail 高亮。文件树不重复添加图谱菜单；`05-Navigation` 保留为正规知识目录。
- Inspector 关联/局部图谱入口与首页统计可打开对应局部/全局图谱，记录浏览历史可返回。

## 数据真相

- 图谱从 `query_mind_space_graph`（bounded `max_nodes=240`/`max_edges=480`）读取真实节点/边；边 `kind` 明确区分：
  - `relation`：正式语义关系（supports/contradicts/depends_on/supersedes 等，来自 Runtime），有方向、来源 `sources`；
  - `wikilink`：仅 Markdown 导航链接，绝不上提升为语义关系；
  - `source`：节点到资料/来源证据的虚线边（局部与详情派生）。
- 孤立/缺失目标（dangling wikilink/relation target）显示为 stub 节点；来源节点显示资料名与页/段落定位。
- 不复制原型 HTML 的固定演示数据；空/非 MindSpace 后端显示真实空态或说明卡片。

## 全局视图

- segmented 切换「全局 / 局部」；全局展示当前 Space 有界网络与统计（显示节点/边、总数、范围）。
- 类别筛选：全部、语义关系、Wikilink 导航、来源；关系类型筛选（runtime 返回类型去重）与节点类型筛选；搜索框按标题/path匹配并高亮/暗淡。
- 节点点击选中并更新 Inspector（类型、path、关系/来源/关联摘要、打开笔记/资料）；双击打开对应笔记；节点/边可键盘访问。
- 缩放：滚轮/按钮（+/-/重置），平移：拖动画布空处；指针事件不影响点击选择。
- 大图降级：当前视图节点 > 160 时减少标签/边细节（明确提示有界/简化显示），底层查询上限防止 10k Vault 一次绘制全部 DOM。

## 局部视图

- 焦点为当前笔记或选中节点；`buildLocalGraph` 只保留焦点、邻接节点、关系/wikilink 端点、来源 stub 与真实来源边；布局以焦点为中心同心环，确定性 seeded 布局单测保证同输入同坐标、结果在画布边界内。
- 无焦点时明确提示选择节点或打开笔记；Inspector 的“在图谱中定位”/笔记工具栏提供入口。
- 验收：`local_graph_mode`、`inspector_local_graph_entry`、`local_graph_source_edges`。

## 验收与限制

- 真实 Electron checks：`global_graph_real_nodes_and_edges`、`graph_rail_highlighted`、`graph_node_selection_inspector`、`graph_zoom_and_pan`、`graph_relation_category_filter`、`graph_relation_type_filter`、`local_graph_mode`、`graph_node_opens_note`、`local_graph_source_edges`、`graph_source_node_opens_real_asset`。
- 截图：`v1-local-graph-light-1280.png`、`v1-graph-light-1280.png`、`v1-graph-dark-1280.png`（最终验收中图谱截图将全局模式重置后捕获，见真实脚本与证据）。
- 限制：当前 V1 为有界全局视图而非无限按需图探索；大 Vault 采用上限 + 筛选 + 局部定位降级，未实现服务端分页式增量展开；跨 Space 图谱不提供。
