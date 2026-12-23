# MindSpace UI V1 — Design Reference v0.2

**状态：用户认可的交互原型 / DESIGN REFERENCE ONLY。** 本目录只供后续 CodeLeveler Desktop UI 开发作为视觉与交互验收基准；它不代表代码已经接入真实 MindSpace Runtime。

## 文件

- `mindspace-ui-v1-prototype-v0.2.html`：自包含、可离线打开的交互原型（演示数据与本机浏览器 localStorage，未调用真实 Runtime）。
- `workspace-light.png`：主工作区浅色参考。
- `workspace-dark.png`：主工作区深色参考。
- `workspace-compact.png`：窄窗口参考。
- `graph-rail-active.png`：独立图谱入口选中状态、图谱交互参考。
- `pdf-reader.png`：内部资料阅读器参考（PDF 页面为模拟呈现，不是实际 PDF 渲染）。

## 已确认的产品定位

点击 CodeLeveler Desktop 左侧一级导航「知识空间」后，在当前应用内打开一个**独立的 MindSpace 工作区**（不是单独安装的 MindSpace 应用、不是浮层后台、不是原七个管理 Tab 换皮）。借鉴 Obsidian 的阅读/写作体验，但保持轻量；项目、领域、知识、资料、导航是人类视角的信息架构。


## v0.2 用户评审调整（2026-12-23）

本版本取代 v0.1，作为后续 MindSpace UI V1 的新视觉与交互参考基线。

1. **删除笔记正文标题下重复的三枚按钮**：`编辑笔记`、`对照原始资料`、`局部图谱`，让内容优先，不重复占用正文空间。
2. **保留真正可用的编辑与来源入口**：编辑仍可从顶部工具栏进入；来源对照仍可从顶部工具栏或右侧来源上下文进入，原功能不删。
3. **知识图谱移至最左侧应用图标栏**：MindSpace 脑图标下方增设关系图谱图标，点击打开全局/局部知识图谱主视图；当前图谱页时高亮该图标。
4. **避免重复入口**：移除左侧文件目录中“智能组织 → 知识图谱”和“05-Navigation → 项目知识地图”这两条与独立图谱重复的演示导航；保留 05-Navigation 目录的结构。
5. **全局/局部不丢**：在图谱内顶部切换全局、局部，右侧仍显示节点关系与来源。

此版本仅修改离线原型与设计文档，不触及 CodeLeveler 产品源码、R5.1 分支或真实 Vault。

## 核心交互与组件

1. 顶部工具栏、文件树/空间切换、中央多标签编辑/阅读、可折叠右侧关联信息；深浅主题遵循 CodeLeveler Graphite 语义 token。
2. CodeMirror 6 作为第一代 Markdown 编辑内核，必须通过 **Editor Adapter** 隔离；原型中的 textarea 不代表正式编辑器方案。
3. 笔记/内置 PDF/图片/DOCX/TXT/OCR、资料页码与关联来源、双向跳转。DOCX 如无原始排版，仅用“提取内容视图”。
4. 全局/局部交互知识图谱：真实 MKP Node / typed Relation / Wikilink，筛选、缩放、拖动、点击跳转；导航 Wikilink 不能冒充语义 Relation。
5. AI 提案审核、Diff、批准/拒绝/应用/暂缓/冲突、来源与版本历史，应融入写作上下文，不打断日常编辑。
6. 笔记保存、Revision、CAS、权限、Source、审批及 Commit Authority 的权威实现仍在现有 Rust MindSpace Runtime。禁止直接访问 SQLite 或由前端自建业务状态机。
7. 当前原型演示的保存、图谱、OCR、PDF 页面、数据均是模拟数据/行为。正式验收必须连接真实 Runtime 和真实原件。

## 设计规范来源和优先级

1. 已确认本 HTML 原型 v0.2：**交互/布局参考**，允许工程上必要的合理适配，但重要结构变更需要用户评审。
2. 当前 CodeLeveler Desktop `products/codeleveler/desktop/src/styles.css` 中 **Graphite** 主题语义 token（浅色/深色）；`src/index.html` 的一级「知识空间」入口；现有组件图标视觉语言。
3. MindSpace Architecture V1.3：R0–R5 MKP/Space/Source/Revision/Proposal/Graph、英文系统目录与 Obsidian 兼容。
4. 真实 Runtime typed protocol/权限/CAS/Commit 的事实永远优先于原型演示逻辑。

## 使用方法

使用 Chrome 或 Safari 直接打开 HTML；不需要联网、npm 或构建。点击导航、笔记、资料、图谱、审核、主题和面板开关体验不同状态。原型会在浏览器 localStorage 存储演示笔记修改；若需要重置，可清除该页面的站点数据。

## 开发启动门槛

先完成 R5.1 安全集成及最终 main 验证，再启动 MindSpace UI V1 开发，可与 R5 Final **并行开发**；最终集成顺序先 R5 Final、后 UI V1。不得修改其他并行任务未提交的代码、Worktree 或 daemon。

## V1 范围外

Obsidian 插件生态、Canvas 白板、任意复杂窗格拆分、云端多人协作、全功能 Word 编辑器、从零自研编辑内核。
