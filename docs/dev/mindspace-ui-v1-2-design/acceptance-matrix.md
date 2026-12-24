# MindSpace UI V1.2 · Final Gate 与验收矩阵

## 身份

| 项 | 值 |
| --- | --- |
| 起始 main | `4d6ae85c4fb0c2d54b8612fc584aa63f2bcbb2dc`（clean，ahead 2） |
| 设计分支 / worktree | `mindspace-ui-v1-2-design` / `CodeLeveler-mindspace-ui-v1-2-design` |
| 正式产品源码 | 未修改；仅设计 / 文档 / 原型目录 |
| 真实 Electron 复验 | debug Runtime `1.0.30 (4d6ae85c4fb0)` + Electron 44.5.1 从当前源码启动 + 隔离 HOME/Vault + 测试 SSE Provider |
| 原型验收 | Chrome（Playwright）file:// 离线；95 checks PASS / 0 errors |

## Final Gate

| Gate | 结果 | 范围 / 证据 |
| --- | --- | --- |
| `SOURCE_AUDIT` | **PASS** | 当前 HEAD `markdown.mjs`、`frontmatter.mjs`、`note-view.mjs`、`editor-adapter.mjs`、`workspace.mjs`、`graph-view.mjs` 等逐项审计；见 `design-audit.md`、`markdown-rendering-gaps.md`、`editor-experience-gaps.md` |
| `CURRENT_ELECTRON_AUDIT` | **PASS** | 当前 HEAD 真实 Electron：V1.1 68/68 + final visual 15/15（40 PNG）；现状截图见 `screenshots/current-electron/` 与 `evidence/current-electron-*` |
| `V02_REFERENCE_AUDIT` | **PASS** | 实际打开 v0.2 `prototype.html`，1280×800 浅 / 深色阅读 / 编辑 / 图谱截图 `screenshots/v02-*`；已披露其正则渲染与 textarea 模拟限制 |
| `MARKDOWN_GAP_ANALYSIS` | **PASS** | 语法 / 交互 / 排版 / 安全矩阵 + serde_yaml `invalid_line` 根因复现 `evidence/logs/current-frontmatter-serde-repro.log` |
| `EDITOR_GAP_ANALYSIS` | **PASS** | E01–E10 + 继承 V1.1 合同 + 原型验证结果 |
| `DUPLICATE_ACTION_AUDIT` | **PASS** | 全量 Action Inventory、区域职责、重复项处理清单、原型动作计数断言 |
| `V03_INTERACTIVE_PROTOTYPE` | **PASS** | 离线 HTML/资源包；95/95 自动检查；66 张截图（v0.3 矩阵、交互状态、v0.2 对照与当前 Electron 对照） |
| `COMMONMARK_GFM_RENDERING` | **PASS** | 原型范围：H2–H6、段落、强调、删除线、嵌套列表、任务列表、引用、分隔线、行内代码、3 个代码块（高亮 + 复制）、短 / 长表、图片、Wikilink、缺失目标、相对链接、锚点、转义 / 实体、原始 HTML 文本。**数学 / Mermaid / 脚注明确未实现，不计入 PASS** |
| `READING_MODE` | **PASS** | 无 Frontmatter 泄漏、无重复 H1、图片 / Lightbox、代码复制、长表内部滚动、TOC、查找、锚点、滚动恢复、9 类阅读检查 |
| `EDITING_MODE` | **PASS** | 直接编辑、Live Preview、内联标题、Properties 行编辑、自动保存、`⌘S`、选区浮条、格式菜单、单 EditorView |
| `SOURCE_MODE` | **PASS** | 完整 Markdown（含 Frontmatter / H1 / 标记）；三模式文档一致；源码模式等宽展示 |
| `FRONTMATTER_LOSSLESS_DESIGN` | **PASS** | 设计契约 + 原型单向行编辑 / CRLF 单测 / 非法 YAML / 原始字节保持；正式实现继续走 Revision/CAS |
| `WIKILINK_NAVIGATION` | **PASS** | 阅读 / 编辑 Live Preview 打开目标、`#heading` 语义、缺失目标样式与 Toast、目标实体去重 |
| `IMAGE_ASSET_PREVIEW` | **PASS** | 图片按 1200×680 比例加载、图注、Lightbox、缺失占位；附件打开内部 TXT / PDF 示例阅读器；正式产品继续 PDF.js |
| `KEYBOARD_AND_IME` | **PASS** | 原型：CDP 中文组合输入、Undo/Redo、列表续行、Tab/Shift+Tab、Markdown 粘贴、选区格式、快捷键、TOC/菜单/模态键盘、图谱方向键；真实 Electron 产品实现尚未开始，不冒充产品通过 |
| `GRAPHITE_THEME` | **PASS** | 浅 / 深色 1600 / 1280 / 960 截图与指标；采用产品 Graphite token，无第二套配色 |
| `RESPONSIVE_LAYOUT` | **PASS** | 6 组 viewport/theme 指标：无页面横向溢出、工具栏不溢出、长表仅内部滚动、960 覆盖面板默认收起与导航关闭；截图逐组核对 |
| `VISUAL_COMPARISON` | **PASS** | v0.2、当前真实 Electron、v0.3 同尺寸对照；差异与限制已披露（v0.2 能力不足不伪造） |
| `UX_SIMPLIFICATION` | **PASS** | 原型 Action Inventory 断言：无保存 / 完成按钮、无正文三按钮、工具栏无搜索框 / 重复新建、模式段唯一、格式菜单唯一；保留安全 / 冲突 / 权限提示 |
| `PRODUCTION_IMPLEMENTATION_PLAN` | **PASS** | R1–R6 分阶段、复用 / 退役清单、依赖与许可证、Electron CSP、安全、测试、性能风险、迁移与前置决策 |
| `USER_DESIGN_SIGNOFF` | **PENDING** | 用户尚未确认 v0.3 设计（见 `design-decisions.md` 7 项取舍） |
| `UI_V12_PRODUCTION_STARTED` | **NO** | 未修改正式产品源码；未替换安装二进制；未 Push / Tag / Release |

## 自动验收分组（原型）

`evidence/prototype/acceptance.json`：**95 checks PASS / 0 console error / 0 pageerror**。

| 组 | 覆盖 | 结果 |
| --- | --- | --- |
| `prototype_initial_edit_mode` | 打开即编辑、三标签、隐藏 Frontmatter/H1、Live Preview 样式、单编辑器 | PASS |
| `commonmark_gfm_reading` | 标题层级、内联样式、嵌套列表 / 任务、表格横滚、代码高亮 / 复制、引用 / hr、Wikilink / 缺失、外部链接安全、HTML 不执行、Frontmatter 不泄漏、图片比例 / 缺失占位、无页面溢出、代码复制剪贴板、Lightbox、查找、TOC、锚点、相对链接、附件阅读器 | PASS |
| `formatting_modes_document_identity` | 三模式同一文档、源码含 Frontmatter / 标记、同一编辑器 DOM 节点 | PASS |
| `frontmatter_title_and_autosave` | 托管只读 / 自定义可编辑、author / tags 行级修改、标题同步 H1 + mkp_title、未触碰字节保持、防抖自动保存、正文保存前缀逐字节一致、`⌘S`、多行跳源码 | PASS |
| `editing_ime_keyboard_and_protection` | 起点 Backspace、`⌘A` 替换仅正文、撤销、CDP 中文组合输入、撤销 / 重做、列表续行、Tab / Shift+Tab、Markdown 粘贴、选区浮条 / 加粗、模式切换选区保持 | PASS |
| `tabs_scroll_and_conflict` | 多标签草稿隔离、阅读滚动恢复、CAS 冲突暂停 / 草稿保留、差异对比 / 复制草稿、基线保存、二次确认重载服务器、关闭脏标签确认 | PASS |
| `file_tree_context_operations` | 文件夹 / 文件菜单、目标目录默认、非法名称 / 冲突、全局新建建子目录、新建文件夹、重命名、复制路径、受保护目录权限、移动到子目录失败、键盘上下文菜单、删除 | PASS |
| `force_graph` | 23 节点 / 89 边、悬停邻居 / 淡化 / 边强调、滚轮缩放、平移、选中 + Inspector、键盘方向 / 选中 / 清除、搜索、设置 / 颜色组 / 筛选、减少动效、适合画布、局部 9 节点中心环、双击打开笔记 | PASS |
| `assets_inspector_review` | 来源 tab 打开 PDF 第 12 页、上一页 / 页码边界、图片 Lightbox、TXT、历史 tab、Review 批准 / 应用 / 拒绝 | PASS |
| `responsive_theme_and_ux_simplification` | 1600/1280/960 × 浅 / 深色无溢出、960 覆盖面板打开 / 导航关闭 / 遮罩关闭、动作收敛计数 | PASS |

## 额外单元证据

- `evidence/logs/prototype-frontmatter-crlf-unit.log`：CRLF 行尾、单行属性 / 标题编辑保留其余字节；serde_yaml 零缩进序列解析字段正确、标题可编辑。
- `evidence/logs/current-frontmatter-serde-repro.log`：当前产品前端解析器对同一 Runtime 序列输出 `invalid_line` 且 `stripMarkdownFrontmatter` 不剥离。

## 真实 Electron 当前基线证据

| 运行 | 结果 | 证据 |
| --- | --- | --- |
| `mindspace-ui-v1-1.mjs`（当前 HEAD 源码 + debug Runtime） | 68/68 PASS，17 PNG，0 renderer error | `evidence/logs/current-electron-v1-1.log`、`evidence/current-electron-v1-1/acceptance.json` + PNG |
| `mindspace-final-visual.mjs`（当前 HEAD 源码 + debug Runtime） | 15/15 PASS，40 PNG，0 renderer error | `evidence/logs/current-electron-final-visual.log`、`evidence/current-electron-final-visual/visual-evidence.json` + gallery + PNG |
| 构建模拟二进制 | `target/debug/leveler` `1.0.30 (4d6ae85c4fb0)` | `evidence/logs/runtime-build.log` |

## 截图清单

- v0.3 矩阵（`screenshots/`）：`v03-edit|read|table-code|source|frontmatter|graph-{light,dark}-{1600x1000,1280x800,960x600}.png`；额外 `v03-graph-hover|settings|local-{light,dark}-1280x800.png`。
- v0.3 交互状态：`v03-compare-product-arch-{read,edit}-light-1280x800.png`、`v03-find-light-1280x800.png`、`v03-asset-pdf-light-1280x800.png`、`v03-asset-image-light-1280x800.png`、`v03-review-light-1280x800.png`、`v03-context-menu-light-1280x800.png`、`v03-new-note-dialog-light-1280x800.png`、`v03-conflict-banner|dialog-light-1280x800.png`、`v03-explorer|inspector-overlay-light-960x600.png`。
- v0.2 对照：`v02-{read,edit,graph}-{light,dark}-1280x800.png`。
- 当前真实 Electron 对照：`screenshots/current-electron/current-{read,edit,frontmatter-edit,frontmatter-source,graph}-*.png`。

## 未验证 / 边界（不得当作 PASS）

| 项 | 状态 | 说明 |
| --- | --- | --- |
| 正式 UI V1.2 产品源码 | **未开始** | 等用户确认设计；本轮未改动产品源码 / 安装二进制 |
| Electron 内嵌 v0.3 原型 | 未验证 | 原型在 Chrome 验证；正式接入后需真实 Electron 重跑全矩阵 |
| 原型 PDF 页 | 原型模拟 | 明确标注示例页，不代表真实 PDF.js 渲染；真实产品能力在 V1 已有证据 |
| 10k 图谱性能 | 设计预算 | 原型 23 节点；正式实现需真实基准与规模门禁 |
| 真实 Obsidian.app GUI | **NOT_TESTED** | 未启动真实 GUI；仅有 V1.1 文件级兼容历史证据 |
| Windows / Linux | 未验 | 仅 macOS arm64 本地 |
| 数学 / Mermaid / 脚注 / 原始 HTML 渲染 | 未实现 | 明确范围外，不冒充支持 |
| 真实外部模型 Provider | 未在本轮跑 | Electron 基线使用本地确定性测试 SSE Provider；不宣称生产就绪 |
| 生产依赖许可证最终批准 | 待批准 | highlight.js（BSD-3-Clause）与 yaml（ISC）需用户批准后加入产品依赖 |
| 文件操作正式 Runtime 协议与引用迁移 | 待设计/批准 | 原型仅演示；正式实现需新增受控 Runtime 命令、权限、CAS 与迁移审计 |

## 用户设计确认清单

详见 `docs/design/mindspace-ui-v1-2/design-decisions.md`：
1. 默认直接编辑 vs 阅读中链接保持阅读；
2. 内联标题同步 H1 + `mkp_title` 的单文档策略；
3. 图谱默认隐藏标签；
4. 文件树是否正式提供删除；
5. 长表格是否需要表头吸顶；
6. 自动保存延迟与冲突保存路径；
7. Properties 自定义单行可编辑、托管只读。
