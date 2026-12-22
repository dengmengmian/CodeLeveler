# Graph, Links & Navigation

## 1. 数据源

- `query_mind_space_graph` 由宿主投影读取权威 State 的非删除 Node/Relation 与 `resolved_wikilink_pairs`；不直接扫描客户端文件。
- `UiMindSpaceGraphEdge.kind` 明确区分：
  - `relation`：正式语义关系（MKP Relation，带 relation_type/status/sources）；
  - `wikilink`：仅导航解析的 Wikilink（解析成功才算边，带 optional `dangling` 标记）。
- 图谱有节点/边上限（默认 300/600），截断时在 UI 明确提示；删除/遗忘节点与边由宿主排除。
- 正式 Relation 与 Wikilink 不互相提升；同节点对两种边可分别显示。

## 2. Desktop 图谱 UI

- SVG 布局（有界力导向，非外部网络/库）；节点显示标题、路径、状态/可信等级；边按类型着色：Relation 实线（按 relation_type class），Wikilink 虚线。
- 过滤：全部（含 Wikilink）、全部 MKP Relation、仅 Wikilink、按具体 relation_type。
- 点击/键盘选择节点高亮邻居并列出关系（来源 ID、dangling 标注），可跳转打开笔记；图例/统计显示节点/边/截断信息。
- 笔记详情同时显示来源与可信等级、正式关系列表、Wikilink 导航列表（明确不充当语义关系）。

## 3. 导航

- Desktop 侧栏：临时会话/默认分区/自定义分区/项目/工作区折叠与拖放顺序由既有 renderer 负责；知识空间入口为一级页面，切换后 Esc/关闭恢复会话。
- 知识空间内部：Space 选择器、系统目录（由 `vault_layout` 决定，英文或 legacy 中文映射）、自定义目录、有界列表分页、搜索命中跳转、关系/Wikilink 打开目标笔记、待处理关联节点跳转。
- Obsidian 互操作：隔离 Obsidian 打开真实 MindSpace Vault；MindSpace reconcile/index 能识别 Obsidian 创建/移动/编辑后的目录与笔记，Wikilink 与 frontmatter 元数据保持。

## 4. 证据

- Rust：`resolved_wikilink_pairs` 逻辑与 R2/Wikilink/frontmatter 测试；`mindspace_integration` 搜索/索引/图谱。
- Desktop fixture：创建 `r3-graph-target` 与 `r3-graph-source`（正文 `[[r3-graph-target]]`），图谱真实出现 `line.kg-edge-wikilink`，切换 Wikilink 过滤后仅保留该边，点击节点显示关联。
- 真实 Desktop：真实 Provider 提交两份知识后图谱显示 4 个真实节点并可选择查看关联。
- 隔离 Obsidian：创建带 frontmatter 与 `[[obsidian-target]]` 的笔记，Obsidian metadata cache 解析正确；通过 Obsidian 重命名/移动到 `01-Projects/obsidian-target.md` 后链接解析跟随更新；`leveler mindspace reconcile`/`nodes list` 索引全部 5 个文件。
