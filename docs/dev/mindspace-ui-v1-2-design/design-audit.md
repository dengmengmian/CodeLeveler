# 阶段 A · 真实产品与原型差距审计

## 审计方法与身份

- 产品源码：本地 main `4d6ae85c4fb0c2d54b8612fc584aa63f2bcbb2dc`；产品代码与 UI V1.1 验证源码 `c50c754c…` 无差异（中间仅 docs 提交）。
- 真实 Electron：Electron 44.5.1 从 `products/codeleveler/desktop` 源码启动，共享 Bridge，真实 debug Runtime `1.0.30 (4d6ae85c4fb0)`，隔离 HOME / Vault / workspace / profile，本地确定性 SSE Provider 仅替换模型响应。
  - 复验脚本：`mindspace-ui-v1-1.mjs` → **68/68 PASS，17 张截图，0 renderer error**（`evidence/logs/current-electron-v1-1.log`、`evidence/current-electron-v1-1/`）。
  - 复验脚本：`mindspace-final-visual.mjs` → **15/15 PASS，40 张截图，0 error**（`evidence/logs/current-electron-final-visual.log`、`evidence/current-electron-final-visual/`）。
- v0.2 参考原型：直接打开 `docs/design/mindspace-ui-v1/prototype.html`，在 Chrome 1280×800 浅 / 深色下截取阅读、编辑、图谱；未修改原文件。
- v0.3 原型：`docs/design/mindspace-ui-v1-2/prototype/index.html`，离线 `file://` Chrome 运行；页面状态为隔离演示数据，不调用 Runtime。

**重要边界**：v0.2 原型的 Markdown 渲染是正则简化实现，不能作为 Markdown 标准；v0.3 原型也不等于正式 Electron 产品。真实 Obsidian.app GUI 未启动；Windows / Linux 未验。

## 一、v0.2 vs 当前真实 Electron vs v0.3

| 维度 | v0.2 参考原型 | 当前真实 Electron（HEAD） | v0.3 原型 |
| --- | --- | --- | --- |
| 窗口结构 | 单 HTML 概念工作区（`UI CONCEPT / v0.2`） | 独立 MindSpace BrowserWindow + 共享 Bridge/Runtime；保留 Chat 窗口 | 浏览器离线原型模拟同一信息架构；不覆盖聊天窗口（正式产品继续独立窗口） |
| Markdown 阅读 | 正则处理 `##/###`、引用、`-` 列表、粗体、行内代码、Wikilink；**无表格、任务列表、删除线、嵌套有序列表、代码高亮、图片、标题锚点** | `marked` GFM lexer + safe DOM writer：标题 / 列表 / 表格 / 引用 / 删除线 / 行内代码 / 代码块 / 外部链接 / Wikilink 基础可用；但 **无图片、无高亮/复制、无锚点 / 目录、相对链接只 Toast、无任务复选框**；**含托管关系列表的笔记因 Frontmatter 解析失败而把原始 YAML 当正文渲染并重复 H1** | 同一 `marked` lexer + 扩展 DOM 渲染器：CommonMark/GFM 排版、代码高亮+复制、图片+Lightbox、任务复选框、标题锚点+TOC、相对链接 / 附件 / Wikilink / 缺失目标 / 外部链接安全分类 |
| Frontmatter | 无 Properties 概念；演示笔记无 YAML | V1.1 已实现折叠摘要、展开源码、源码模式、无损保存、CRLF 与非法 YAML 保留；**但前端校验器不识别 serde_yaml 零缩进序列，实际托管关系笔记被判 invalid → 阅读泄漏 YAML / 编辑强制完整源码** | 真实 `yaml` 解析投影 + 原始偏移行级编辑；默认折叠 Properties；选填原型样例采用 Runtime 零缩进序列；字段编辑只改目标行，CRLF 保留；多行 / 嵌套只读跳源码 |
| 编辑模式 | `textarea` 模拟 Markdown 文本；独立 `保存修改`；无自动保存；无 Properties | CM6 + Editor Adapter；独立 `编辑` / `保存修改` / `完成`；编辑模式外层静态标题 + 编辑器内原始 `# 标题` 重复；格式栏常驻 `B/H/[[/`/``、`正文 / 完整源码`、提示；无 Live Preview，无自动保存 | 默认直接编辑（Live Preview）；内联标题 + Properties + 自动保存状态；单 CM6 view 复用；源码模式切换；选区浮条；无重复保存/完成按钮 |
| 文件树 | 纯展示 + 折叠；顶部 `新建笔记`、`导入资料`；无右键菜单 | 真实目录树 + 搜索 + `新建笔记` / `导入资料`；Tab `+` 也新建笔记；新建笔记仅目录下拉，无子目录创建；无右键新建 / 重命名 / 移动 / 复制路径 / 删除 | 文件树顶部两个简洁图标新建笔记 / 新建文件夹；右键 / 键盘上下文菜单完整；全局新建可选择目录树并现场建子目录；文件冲突、非法名称、权限、移动失败都有可见状态 |
| 知识图谱 | 静态 SVG 位置 + 固定矩形节点，所有标签常驻；只有缩放 / 拖动画布 | 真实 MKP 数据 + 真实关系 / Wikilink / Source 区分；静态确定性布局；矩形节点 + 常驻标签；悬停无邻居高亮；无颜色组 / 力学设置 / 减少动效 | 真实交互的力导向图（23 节点 / 89 连接）；默认无标签；悬停名称 + 一阶邻居 + 增强边 + 其他淡化；缩放 / 平移 / 拖节点 / 搜索 / 筛选 / 颜色组 / 减少动效 / 键盘；全局 + 局部中心高亮；10k 仅设计预算 |
| 阅读 / 编辑 / 源码 | 只有阅读与 textarea 两种；无源码模式 | 阅读与 CM6 编辑两模式；编辑内可切 `正文 / 完整源码`；阅读与编辑是显式模式按钮 | 顶部统一三模式段；同一 Markdown 原文、同一文档身份；不销毁 CM6；阅读 / 编辑 / 源码切换保留选区与滚动位置 |
| 关联 Inspector | 右侧面板展示模拟关联 / 来源 / 历史 | V1.1 已做实体去重，语义 / 方向 / Source 保留；来源、历史 tabs；Inspector 关联卡片 + 底部「在图谱中定位」 | 保留三 tabs 与去重；关联只列笔记实体，来源资料独立到来源 tab；局部图谱入口保留；无重复解释段落 |
| 审核 | 模拟列表 + Diff | 真实 Proposal / Issue / 长 Diff 粘性操作栏 / 应用 / 冲突（V1.1 PASS） | 保留结构的最小交互评审流程：批准 / 暂缓 / 拒绝 / 应用到笔记 / 重新打开；不触碰生产状态 |
| 响应式 960×600 | 参考图 workspace-compact 常驻 Explorer + Inspector 收窄 | 960 下 Inspector 隐藏，Explorer 仍常驻约 234px，正文列被压缩到约 600px 内 | `<=1100px` Explorer / Inspector 都默认收起为覆盖面板，正文使用约 760px 列宽；打开面板有遮罩，导航后自动收起 |
| 视觉语言 | Graphite 近白 / 超深色，概念原型 | Graphite 语义 token，生产组件风格 | 沿用 Graphite token；技术文档排版、代码块、表格、Properties 与图谱更低噪声；所有截图有浅 / 深色 |

**结论**：当前真实 Electron 相比 v0.2 参考**不是简单「有差异」：真实产品已有真实 Runtime、PDF.js、Review、Inspector 去重等 v0.2 没有的能力，但阅读 / 编辑主链路在含托管关系 YAML 的真实笔记上明显退化，且文件树与图谱仍停留在管理型而非知识编辑器型交互。** v0.3 以当前真实能力为继承基线，不重新实现数据系统。

## 二、问题清单

| ID | 分类 | 实际截图 / 源码位置 | 当前问题 | 用户影响 | v0.3 设计 |
| --- | --- | --- | --- | --- | --- |
| A01 | `MARKDOWN_RENDERING` / `FRONTMATTER` / `TYPOGRAPHY` | `screenshots/current-electron/current-read-light-1280.png`、`current-read-dark-960.png`；`frontmatter.mjs:286-328`；`store.mjs:380`；复现日志 `evidence/logs/current-frontmatter-serde-repro.log` | 托管关系笔记的 Frontmatter 以 serde_yaml 零缩进序列写出；当前 `parseMapping` 的 `consumeIndented` 只接受缩进行，遇到顶层 `- id:` 报 `invalid_line: 第 10 行不是有效的 key: value 字段`；`stripMarkdownFrontmatter` 不剥离，阅读模式把整段 YAML 当正文段落 / 列表渲染，并因首元素不是 H1 而重复显示 H1 | 用户打开真实笔记先看到技术 YAML 与重复标题；阅读不可用；违反 V1.1 已声明的折叠契约 | v0.3 解析器按 YAML 语义与原始字段偏移扫描，允许零缩进序列；阅读严格区分合法 Properties 与正文；无效 YAML 明确告警且不冒充渲染 |
| A02 | `READ_EDIT_DISCONTINUITY` / `EDITOR_EXPERIENCE` / `FRONTMATTER` | `current-edit-light-1280.png`、`evidence/current-electron-v1-1/v11-frontmatter-source-light-1280.png`；`note-view.mjs:100-185`、`workspace.mjs:3150-3195` | 同一解析缺陷使编辑模式直接强制「完整源码」：工具条提示 `Frontmatter 无法解析 · 完整源码已保留`，用户看到 `---`、`# 产品架构`、`##` 原始源码；外层静态 H1「产品架构」与编辑器内 `# 产品架构` 同时存在 | 每次编辑关系笔记都被迫读源码，期待所见即所得的用户无从下手 | 默认写作模式隐藏 Frontmatter 并用 Properties 摘要；内联标题与首个 H1 同源；正常笔记不再被迫源码；只有真正非法 YAML 回退源码并告警 |
| A03 | `MARKDOWN_RENDERING` / `LINK_AND_ASSET` | `markdown.mjs:56-99`、`note-view.mjs:197-207`、`current-read-light-1280.png` | `marked` 仅做了基础标签映射：无标题 id / 锚点 / TOC；图片分支只生成 `[图片：alt]` 占位（`onImage` 未传）；代码块无语言标签、无高亮、无复制；任务列表只输出 `☑`/`☐` 文本；`#anchor` 与相对文件链接无法导航（`#` 在 `fileDestination` 被拒绝；相对链接仅 Toast）；表格无独立可滚动容器类名的文档级样式；无脚注 / 数学 / Mermaid | 长技术文档不可导航、不能看图、代码不能复制高亮、任务清单是假控件、文档内链接失效 | `markdown.js` 扩展安全 DOM writer：heading slug+TOC/锚点、GFM task checkbox、代码语言+highlight.js+复制、图片 figure+Lightbox+缺失占位、相对 / 附件 / 外部链接分类、表格滚动容器；明确不支持的扩展语法 |
| A04 | `CONTENT_DENSITY` / `DUPLICATE_ACTION` | `current-read-light-1280.png`、`current-edit-light-1280.png`；`note-view.mjs:60-70`、`workspace.mjs:3130-3150` | 笔记标题在正文 H1、工具栏面包屑中出现；路径在工具栏面包屑与标题下 `ms-doc-sub` 重复；`已保存 / 编辑中` 同时出现在工具栏、标题下、底部状态栏 | 顶部信息重复，正文开始位置被下推，内容不优先 | 工具栏面包屑只保留 Space / 目录路径（当前笔记不再重复标题）；标题下只保留内联标题 + 折叠 Properties；保存状态只在工具栏一处；移除独立状态栏重复状态 |
| A05 | `DUPLICATE_ACTION` / `REDUNDANT_COPY` | `workspace.mjs:2577-2620, 3104-3108, 3150-3185, 3902-3935`；`note-view.mjs:100-126` | Explorer 搜索框、工具栏搜索图标、`⌘K` 三处搜索入口；Explorer `新建笔记`、Tab `+` 两处新建；工具栏 `保存修改` + `完成` + 状态文字 + 格式栏提示「Markdown · ⌘S 保存」；底部状态栏再次显示编辑 / 未保存 | 同一动作多个入口，认知负担与标题栏拥挤；用户需要判断用哪个 | 搜索归 Explorer 一处（`⌘K` 打开 / 聚焦）；新建归 Explorer 顶部（`⌘N` 快捷）；删除 Tab `+`；保存变为自动保存状态；删除保存 / 完成按钮；模式段统一到工具栏 |
| A06 | `FILE_EDITING` / `NAVIGATION_DUPLICATION` | `workspace.mjs:2404-2535, 2577-2625`；当前 Electron 文件树截图 `current-electron-final-visual/markdown-read-light-1280.png` 左侧 | 文件树只有展开 / 打开；没有右键菜单、重命名、移动到、复制路径、删除、新建文件夹；新建笔记对话框目录是固定系统目录 `<select>`，不能在目标目录下建子目录 | 无法在应用内完成基本文件组织；用户被迫回到 Finder / Obsidian；新建位置受限且冲突 / 非法名 / 权限错误缺少统一可见状态 | 右键 / 键盘上下文菜单：文件夹（新建笔记、新建文件夹、重命名、移动到、复制路径、删除），文件（打开、重命名、移动到、复制路径、删除）；顶部简洁新建笔记 / 新建文件夹；目标目录树选择器 + 现场创建子目录；原型演示各类错误态；正式实现走 Runtime 权限与引用审计 |
| A07 | `CONTENT_DENSITY` / `NAVIGATION_DUPLICATION` | `store.mjs:560+ layoutGraph`、`graph-view.mjs:318,389-410,492`；`current-electron/current-graph-light-1280.png`、`current-graph-dark-1280.png` | 图谱是确定性静态位置矩形节点 + 常驻名称 / 类型标签；无悬停一阶邻居高亮、无节点拖动、无力导向聚类、无颜色组 / 力学设置 / 减少动效；默认标签拥挤 | 图谱像静态图表而非可探索知识网络；看不出关系聚焦 | v0.3 力导向图谱：圆形灰色节点 + 低对比线条；标签默认隐藏，悬停显示名称 + 一阶邻居；悬停 / 选中 / 局部中心 / 搜索显示标签；设置面板集中筛选、颜色组、外观、力学、动效；局部中心高亮 |
| A08 | `CONTENT_DENSITY` / `FRONTMATTER` | `current-electron/v11-frontmatter-after-light-1280.png`、`v11-frontmatter-expanded-light-1280.png` | V1.1 折叠卡在编辑器顶部占据一整块带边框卡片 + chips；托管字段与自定义字段混合成标签墙；正文 H1 仍在卡片下面；默认仍先看到摘要卡而不是纯正文 | 编辑区顶部视觉重量大；Properties 与正文层级不清 | 标题下折叠为一行 `属性 14`；展开才显示行式 Properties（自定义可编辑，托管只读标记，多行跳源码）；正文编辑区从 H1 下方直接开始，无重复标题 / 卡片 |
| A09 | `MARKDOWN_RENDERING` / `EDITOR_EXPERIENCE` | v0.2 `screenshots/v02-*.png`；`docs/design/mindspace-ui-v1/prototype.html` | v0.2 原型的 `renderMarkdown` 是正则拼接，不能处理 GFM 表格、任务清单、删除线、嵌套有序列表、代码高亮、图片、标题锚点；编辑器是 textarea 而非 CodeMirror；无 Properties / 自动保存 / 右键菜单 / 力导向图 | 若把 v0.2 当 Markdown / 编辑标准会误判质量；新原型必须补足真实能力而不只是换皮 | v0.3 保留 v0.2 的信息架构与操作精简决策，以真实解析器、CM6 与真实交互重做内容层 |
| A10 | `RESPONSIVE` / `TYPOGRAPHY` | `current-read-dark-960.png`、`current-electron-final-visual/markdown-read-light-960.png`；`styles.css:5470+` | 960 宽度下 Explorer 仍常驻 234px，Inspector 隐藏但正文只余约 600px；H2/H3 字号层级弱，正文 14px / 1.9 行高在长技术文档里偏大行距与弱标题对比；代码块与表格无图注 / 表头容器语义 | 窄窗口阅读效率低；技术长文层级不够清楚 | `<=1100px` Explorer / Inspector 覆盖式默认收起；正文 `15px/1.78`、H2 22px + 分隔线、H3 17px、代码块带语言头、表格独立圆角横向滚动、图片图注；1600/1280/960 无页面横向溢出 |
| A11 | `TYPOGRAPHY` / `CONTENT_DENSITY` | `current-read-light-1280.png`、`current-edit-light-1280.png` | 编辑器高度 `clamp(420px, 60vh, 720px)` 内部滚动，外层正文滚动 + 编辑器滚动双滚动；阅读页无目录 / 查找；标题 / 路径 / 更新信息占多行 | 长文档总在容器内滚动；阅读缺少文档工具；标题与元信息区域高 | 单一页面滚动容器 + CM6 自适应高度（原型验证可行；生产注意长文视口虚拟化）；标题、Properties、正文连续；文档查找与 TOC 齐备 |
| A12 | `NAVIGATION_DUPLICATION` | `workspace.mjs:2268-2282, 3170-3185`、Inspector current screenshots | Inspector 相关内容为 V1.1 已去重实现（**不是当前缺陷**）；但当前仍把关联知识、来源资料入口在关联卡片和来源 tab 间部分重叠，并附「在图谱中定位」按钮 | 关联 / 来源职责边界仍可更清晰 | 保留 V1.1 去重语义；关联 tab 只列有向 / 反向 / Wikilink 笔记实体，来源 tab 只列来源资料与页码；保留单个上下文「查看局部图谱」；不新增说明长句 |
| A13 | `NAVIGATION_DUPLICATION` | current Review screenshots + V1.1 evidence | Review 长 Diff 粘性操作、审批 / 拒绝 / 暂缓 / 恢复 / 冲突已由 V1.1 验证；**不重复标为当前缺陷** | 无 | 保留现有 Review 交互模型；v0.3 原型仅演示最小提案批准 / 应用 / 拒绝，不重写审核引擎 |
| A14 | `MARKDOWN_RENDERING` / `LINK_AND_ASSET` | `note-view.mjs` reading callbacks, `markdown.mjs` | 阅读模式不显示图片；附件只能通过 Wikilink 打开资料；相对标准链接点击只能 Toast；标题锚点无法定位；代码无高亮 / 复制；无任务复选框 | 阅读只是「能看字」，不像完整知识编辑器 | 阅读支持真实本地图片、附件、相对链接、锚点、代码复制高亮、TOC / 查找 / Lightbox；资料阅读器保留 PDF / 图片 / TXT 内部查看结构 |

## 三、已确认继承、不得回退的 V1.1 / V1 能力

- 独立 MindSpace `BrowserWindow`、主聊天窗口保持、同一共享 Bridge 与 Runtime；v0.3 正式实现不改动该结构。
- Editor Adapter 封装 CM6 类型；业务层不直接依赖 CM6 内部类型（v0.3 生产计划沿用 Adapter 接口扩展）。
- Frontmatter 无损保存、Revision / CAS、冲突保留草稿、CRLF 保留、非法 YAML 保留完整源码（V1.1 已验证；A01 是解析器兼容性缺口，不是要求推翻 V1.1 设计）。
- Inspector 实体去重、Review 长 Diff 粘性操作、PDF.js 内部阅读器、OCR 对照、Backup / Restore / Cutover、Graphite 深浅 token、多标签持久化。
- 图谱语义：Wikilink 是导航边，不冒充语义 Relation；语义 Relation 保留类型、方向、状态与 Source；v0.3 原型图谱也保持三类边分离并在 Inspector 显示类型标签。

## 四、审计结论

1. 用户反馈的「实际 UI 与原型差异、Markdown 渲染不理想、编辑不成熟、按钮重复、说明文字多、不像真正知识编辑器」在真实 Electron 中都能定位到具体源码与截图，而非纯视觉偏好。
2. 最优先的真实缺陷是 **A01/A02：当前 Frontmatter 校验器与 Runtime serde_yaml 输出不一致，导致真实关系笔记的阅读 / 编辑主链路失效**。
3. 其次是阅读能力缺口（A03/A14）、编辑模式割裂与重复标题（A02/A04/A11）以及文件组织 / 图谱的交互差距（A06/A07/A09）。
4. v0.3 原型的视觉与交互已按上述问题重构并验证；正式产品仍需按 `production-implementation-plan.md` 接入真实 Runtime、权限、Revision / CAS 与 Electron 验收。
