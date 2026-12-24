# MindSpace UI V1.2 · v0.3 交互原型与设计包

**状态：设计原型 / 待用户评审。**
`USER_DESIGN_SIGNOFF = PENDING`，`UI_V12_PRODUCTION_STARTED = NO`。本目录不修改、也不替代正式 MindSpace 产品实现；正式源码集成方案见 [`docs/dev/mindspace-ui-v1-2-design/production-implementation-plan.md`](../../dev/mindspace-ui-v1-2-design/production-implementation-plan.md)。

## 结论

- 本轮交付一个**离线可打开、真实可操作**的 v0.3 HTML 原型（`prototype/index.html`），以及完整设计审计、交互契约和正式实施计划。
- v0.3 使用 **marked lexer + DOM allowlist** 渲染 CommonMark / GFM，使用 **CodeMirror 6** 作为唯一编辑内核，阅读 / Live Preview 正文编辑 / 完整源码三种模式共享同一份原始 Markdown。
- 修正了当前真实 Electron 在含托管关系列表的笔记上显示的三个直接问题：**Frontmatter 解析器不识别 serde_yaml 零缩进序列导致阅读视图泄漏原始 YAML 与重复 H1、编辑模式被迫回退完整源码、标题在编辑器内外重复出现**。
- 原型实现了 Obsidian 风格的**文件树右键上下文菜单、新建笔记目标目录选择与子目录创建、可拖动 / 缩放 / 悬停高亮的力导向知识图谱、写作区原位编辑与防抖自动保存、CAS 冲突对比与草稿保留**。
- 复现验证：95/95 浏览器交互检查通过、0 console/page error；当前真实 Electron（HEAD `4d6ae85c`）重新执行 V1.1 68/68 与 final visual 15/15（40 张截图）作为基线审计证据；真实 Obsidian GUI 未启动。

## 直接打开原型

双击打开：

```text
prototype/index.html
```

- 不需要服务器、网络、npm 或构建；所有解析器、编辑器、字体回退、图标、图片、资料和 Markdown 样例都在本地。
- 演示状态只保存在该页面所在源的 `localStorage`，**不会写入真实 Vault**；更多菜单中的「重置演示数据」可恢复初始状态。
- 建议使用 Chromium / Chrome（原型用 Chrome 与 Playwright 验证；正式产品运行在独立 Electron BrowserWindow，尚未接入）。

## 目录

| 路径 | 内容 |
| --- | --- |
| `prototype/index.html` | 离线原型入口（加载本地 CSS 与打包后的 `app.bundle.js`） |
| `prototype/styles.css` | Graphite 语义 token、Markdown 排版、Live Preview、图谱、面板、响应式、深浅主题 |
| `prototype/js/` | 可读源码：`app.js`、`frontmatter.js`、`markdown.js`、`editor.js`、`graph.js` |
| `prototype/app.bundle.js` | 由 `js/app.js` 打包生成的离线脚本（原型运行实际加载） |
| `prototype/build-fixtures.mjs` | 从 `fixtures/` 生成 `fixtures-data.js`（离线数据模块） |
| `prototype/verify.mjs` | 可复现的 Playwright 交互验收脚本（95 checks） |
| `prototype/vendor/` | marked、CodeMirror 6、highlight.js、yaml 的本地副本与许可证 |
| `fixtures/` | 复杂 Markdown 样例、混合语言样例、Frontmatter 样例、虚拟 Vault 与本地资料 |
| `screenshots/` | 1600/1280/960 × 浅/深色截图矩阵、交互状态截图、v0.2 对照与当前真实 Electron 截图 |
| `design-decisions.md` | 关键产品 / 技术取舍与未采用方案 |
| `THIRD_PARTY_NOTICES.md` | 原型依赖与许可证 |

内部审计报告、逐项问题清单、动作盘点、正式实施计划和验收证据位于 `docs/dev/mindspace-ui-v1-2-design/`（本工作树随分支保留）。

## 已经真实实现 vs 原型模拟 vs 后续正式实现

| 能力 | 原型状态 | 说明 |
| --- | --- | --- |
| CommonMark + GFM 阅读渲染（标题、段落、强调、删除线、嵌套列表、任务列表、引用、表格、行内代码、代码块、链接、图片、Wikilink、转义） | **原型真实实现** | `marked.lexer` 解析 + 手写 DOM allowlist 写入；原始 HTML 作为文本显示，不进入 HTML 解析器 |
| 代码语法高亮 / 语言标签 / 复制 | **原型真实实现** | highlight.js（common 构建）仅在阅读模式渲染；复制使用浏览器剪贴板 API 与本地回退 |
| 图片本地加载、图注、点击放大 Lightbox；缺失图片占位 | **原型真实实现** | 本地 `assets/knowledge-flow.png`；远程 / 不存在路径显示可见占位，不静默丢失 |
| 阅读 / 正文编辑 / 完整源码三模式共享同一份 Markdown | **原型真实实现** | 同一个 CM6 `EditorView`，按标签保存 `EditorState`；不销毁重建；源码模式重新配置 Compartment |
| 标题、Properties、Frontmatter 行级无损编辑 | **原型真实实现** | `yaml` 仅做解析投影；单行字段按原始偏移替换；多行 / 嵌套字段标记只读并在源码编辑；CRLF 行尾保留 |
| 防抖自动保存、保存中 / 未保存 / 已保存 / 冲突状态 | **原型真实实现（演示存储）** | 900ms 防抖 + 340ms 模拟保存延迟；写入浏览器演示状态而非 Runtime |
| CAS 冲突对比、暂停覆盖、保留草稿、重新加载服务器版本 | **原型真实实现（演示状态机）** | 通过「模拟保存冲突」触发；真实 `Revision / CAS / KnowledgeCommitAuthority` 仍由正式 Runtime 实现 |
| 文件树右键菜单、新建笔记 / 文件夹、重命名、移动、复制路径、删除 | **原型真实实现（演示 Vault）** | 操作作用于演示状态；非法名称 / 冲突 / 受保护目录 / 移动失败均有可见错误 |
| 全局 / 局部力导向图谱、悬停邻居、缩放、平移、拖节点、搜索、筛选、颜色组、减少动效、键盘选择 | **原型真实实现** | 23 个节点、89 条连接；默认隐藏全部标签；无虚构重要性评分 |
| Wikilink、相对链接、标题锚点、附件打开内部资料阅读器 | **原型真实实现** | 目标解析限于当前演示 Vault；缺失目标明确提示 |
| 文档搜索、TOC、选区格式浮条、IME、Undo/Redo、列表续行、Tab/Shift+Tab、粘贴 | **原型真实实现** | 通过 Chrome 自动化与 CDP IME 组合输入验证 |
| 多标签草稿隔离、阅读位置恢复、关闭脏标签确认 | **原型真实实现** | 每标签独立 CM6 state / 滚动位置；演示状态持久化 |
| PDF 阅读器页面 / 页码 / 缩放 | **原型模拟** | 原型用本地排版示例页（标明「原型资料页 · 非真实 PDF 渲染」）演示页码与来源定位；正式产品继续使用 PDF.js 真实原件 |
| TXT / 图片资料阅读器 | **原型真实实现** | 本地文本与图片；正式产品接入真实 Asset Authority |
| 文件系统写入 / Runtime Revision / CAS / 权限 / 审批 | **不接入** | 原型不打开 Runtime，不直接写 Vault；正式实现计划复用现有 Authority 并补齐受控文件操作命令 |
| 10k 节点图谱 | **仅设计预算** | 原型 23 节点用 SVG + 主线程模拟；生产设计要求有界投影、Worker 布局与 Canvas/WebGL 渲染 |
| 数学公式、Mermaid、脚注、HTML 渲染、插件体系 | **未实现（明确范围外）** | 样例中作为普通文本存在，不冒充支持 |
| 真实 Obsidian.app GUI 兼容 | **未验证** | V1.1 文件级兼容已通过；本轮未启动 Obsidian GUI |

## 互动速查

- 文件树：右键文件夹 / 文件；`Shift+F10` 或 `ContextMenu` 打开上下文菜单；顶部两个图标分别新建笔记、新建文件夹。
- 文档：点击笔记默认直接进入写作；顶部模式段切换 `阅读 / 编辑 / 源码`；标题直接输入；`属性` 展开后可改自定义单行属性；多行值点「源码编辑」。
- 编辑快捷键：`⌘B / Ctrl+B` 加粗、`⌘I` 斜体、`⌘K` 插入 Wikilink、`⌘S` 立即保存、`⌘F` 文档内查找、`⌘Z / ⇧⌘Z` 撤销重做；选中文本出现格式浮条。
- 自动保存：停止输入约 900ms 后自动保存；`更多（…）→ 模拟保存冲突（演示）` 会在下一次保存触发冲突。
- 图谱：Rail 最左侧脑图标下方为图谱入口；悬停节点显示名称与一阶邻居，点击选中并更新 Inspector，双击打开笔记，滚轮缩放，拖动画布 / 节点，方向键移动焦点，`Enter` 选中，`Space` 打开，`Esc` 清除。
- 阅读：代码块「复制」、表格内部横向滚动、图片点击放大、`⌘F` 查找、工具栏目录、标题锚点、Wikilink / 相对链接 / 附件跳转。
- 窄窗口：`<=1100px` 时文件树与 Inspector 默认收起为覆盖面板，通过工具栏左侧 / 右侧按钮打开，点击遮罩或导航后关闭。
- 主题：Rail 底部按钮切换浅色 / 深色；不重置文档或标签状态。

## 复杂样例

- `fixtures/complex-markdown.md`：H1–H6、软 / 硬换行、中英混排、强调 / 删除线 / 行内代码、嵌套有序 / 无序列表、任务列表、两层引用、Rust / JavaScript / 文本代码块、短表 + 7 列长表、图片、Wikilink、缺失 Wikilink、缺失图片、相对链接、附件链接、标题锚点、转义与字符实体、超长段落。
- `fixtures/mixed-language.md`：中英混排、长 URL、长行内代码、混合强调。
- `fixtures/frontmatter.md`：注释、引号、数组、多行块标量、托管字段、嵌套关系 / 来源、CRLF 兼容性设计目标。
- `fixtures/vault/`：20 篇笔记与 3 个本地资料（PDF / PNG / TXT）构成原型中的虚拟知识空间与图谱数据。
- 所有 `mkp_relations` / `mkp_sources` 采用与真实 Runtime serde_yaml 输出一致的**零缩进序列**格式，用于直接覆盖当前前端解析器的缺陷回归。

## 复现验证

在拥有 Playwright 与系统 Chrome 的环境中：

```bash
PLAYWRIGHT_PATH=file:///path/to/playwright/index.mjs \
  node docs/design/mindspace-ui-v1-2/prototype/verify.mjs
```

脚本默认把 `acceptance.json` 写入 `docs/dev/mindspace-ui-v1-2-design/evidence/prototype/`，可用 `VERIFY_OUTPUT` 指定其它目录。修改 `js/` 后按以下命令重打包离线脚本与 fixtures：

```bash
node docs/design/mindspace-ui-v1-2/prototype/build-fixtures.mjs
cd docs/design/mindspace-ui-v1-2/prototype && \
  esbuild js/app.js --bundle --format=iife --target=chrome124 --outfile=app.bundle.js
```

结果保存在 `docs/dev/mindspace-ui-v1-2-design/evidence/prototype/acceptance.json`：95 checks PASS、0 console/page error。截图生成脚本与视觉矩阵说明见审计报告 `acceptance-matrix.md`。

## 明确边界

- 原型交互通过不代表正式 UI V1.2 已实现；正式实现需要按 `production-implementation-plan.md` 接入真实 Electron、共享 Bridge、Runtime 权限 / Revision / CAS / KnowledgeCommitAuthority。
- 原型的演示保存、冲突、文件操作与 PDF 页不是产品能力证明；不能用原型通过替代真实 Electron 验收。
- 正式实现不得把原型中的 HTML 渲染、演示状态或模拟冲突分支带入生产逻辑。
