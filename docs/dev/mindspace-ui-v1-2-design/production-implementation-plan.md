# MindSpace UI V1.2 正式实施计划（待用户确认设计后启动）

> 本轮只交付设计与交互原型，**未修改正式产品源码**。以下计划须在用户确认 v0.3 方向后按独立开发任务实施；不改变 Runtime 权威、独立 MindSpace 窗口、Editor Adapter、Revision / CAS、KnowledgeCommitAuthority、Graphite token 与现有 Vault / MKP 数据。

## 总体阶段

```text
UI-V1.2-R1  Markdown Renderer
UI-V1.2-R2  CodeMirror Writing Experience
UI-V1.2-R3  Navigation & Action Simplification
UI-V1.2-R4  Reader / Inspector Integration
UI-V1.2-R5  Real Electron & Obsidian Validation
UI-V1.2-R6  Local Main Integration & Cleanup
```

每阶段独立可验证、可回退；先内部模块与单元 / DOM 契约测试，再接真实 Electron；不得以原型通过替代产品验收。R1–R4 实施时保持旧行为可通过开关 / 小步替换对照；最终 R6 再删除旧路径和标记。

## R1 · Markdown Renderer

### 范围与文件

- `products/codeleveler/desktop/src/markdown.mjs`
- `products/codeleveler/desktop/src/styles.css`（`.ms-doc-body` / `.markdown-*`）
- `products/codeleveler/desktop/src/mindspace/note-view.mjs`（阅读调用参数）
- `products/codeleveler/desktop/src/mindspace/frontmatter.mjs`（解析器修复，R2 共用）
- `products/codeleveler/desktop/test/*` 新增渲染 DOM 合同测试
- `products/codeleveler/desktop/THIRD_PARTY_NOTICES.md`（如加入依赖）

### 工作

1. **修复 Frontmatter 解析根因**：`frontmatter.mjs` 支持 serde_yaml 零缩进序列，或替换为 `yaml` 解析校验 + 原始偏移扫描；`parseFrontmatter` 区分 `valid` 与字段行号。新增回归：真实 Runtime 生成的 `mkp_relations`（含嵌套 `sources`）→ valid；阅读不泄漏；编辑不强制源码。
2. 扩展 `renderMarkdown` / DOM writer：
   - heading 生成唯一 id + 锚点按钮；返回 TOC 数据；
   - task list 输出禁用 checkbox（`disabled`、`checked`、`aria-label`），不再用 `☑/☐` 文本；
   - code block 输出语言标签 + 复制按钮 + 可选高亮；复制原始 text；
   - table 包装为 `.md-table-scroll`（独立横滚、`tabindex`、可访问标签）；
   - image：接收 Runtime Asset 解析回调，输出 `figure > img + figcaption`；缺失可见占位；只允许本地受控路径；
   - link：http/https → `<a target=_blank rel=noopener noreferrer>`；相对链接 → 解析到笔记 / Asset；`#heading` → 锚点；危险 scheme 拒绝可点击；
   - 原始 HTML 保持文本节点；Wikilink 保持现有解析并支持 alias / anchor / 缺失状态；
   - 长链接 / 内联代码换行，代码块只在自身滚动。
3. 阅读 UI 扩展：H2–H4 目录弹层、`⌘F` 文档查找（CSS Highlight API 或等价、可降级）、Lightbox、代码复制、图片放大、阅读滚动恢复（由 `workspace.mjs` 持久化每标签每模式 `scrollTop`）。
4. 排版：按原型 Graphite token 更新 `.ms-doc-body`（15px/1.78，h2 分隔线、代码块头、表格、图注、任务列表、引用等）；保持现有跨平台字体栈。
5. 依赖评估：`highlight.js`（BSD-3-Clause）加入依赖前检查包体、语言子集、许可证、CSP、lockfile、supply-chain；若只用少数语言，可仅打包子集并懒加载。`marked` 已在依赖中，不新增解析器。

### 验收（R1）

- 复杂 fixture DOM 合同：H2–H6、强调 / 删除线、嵌套列表、任务复选框、引用、表格短 / 长、代码语言 / 高亮 / 复制、图片加载 + 缺失占位、Wikilink / 缺失 Wikilink、相对链接 / 附件、锚点、外部链接安全、原始 HTML 文本、无页面横向溢出。
- serde_yaml 零缩进序列 fixture：阅读无 YAML 泄漏、无重复 H1、编辑默认正文不强制源码。
- 安全测试：`javascript:` / `data:` / 带凭据 URL / `..` 图片 / 原始 `<script>` / `<img onerror>` 不执行。
- 真实 Electron 下与 V1.1 现有阅读回归全部通过；不修改 Runtime。

## R2 · CodeMirror Writing Experience

### 范围与文件

- `src/mindspace/editor-adapter.mjs`（保留 Adapter 边界，扩展编写体验）
- `src/mindspace/frontmatter.mjs`（字段跨度 / 行级编辑 API；与 R1 共用）
- `src/mindspace/note-view.mjs`（内联标题、Properties、模式切换、选区浮条视图）
- `src/mindspace/workspace.mjs`（默认 edit、自动保存、草稿 / 冲突状态、标签关闭、滚动恢复）
- `src/mindspace/store.mjs`（若需要保存视图元数据；不改变持久化真源）
- `src/styles.css`
- `test/frontmatter.test.mjs` 等

### 工作

1. **保留 Editor Adapter 接口**：仍封装 `EditorView` / `EditorState` / `Decoration` / `Compartment`；业务层不接触 CM6 内部类型。新增内部标记 / 视图 API（不泄露类型）。
2. **Live Preview 装饰**：使用 Markdown syntax tree 或等价 token / 行扫描为正文模式提供非活动行排版（标题、强调、删除线、行内代码、引用、无序 bullet、链接、Wikilink）；活动行保留原始标记；装饰仅视图层，不改变文档。保护隐藏 Frontmatter 与首个 H1：选区守卫 + 文档变更守卫（复用原型 `retargetSelection` / 拒绝覆盖受保护区间的思路；生产实现用 CM6 原生 TransactionSpec 构造，避免一次性抽象）。
3. **内联标题**：编辑模式标题输入直接更新首个 H1 与 `mkp_title`（同一文档、一次保存、同一 Revision）；空值 / Esc / Enter / IME 语义；阅读与正文隐藏重复 H1；完整源码显示全部。
4. **Properties 面板**：标题下折叠 `属性 N`；展开行式字段；自定义单行可编辑（原始跨度替换，保留行尾注释 / 引号 / CRLF）；托管只读；多行 / 嵌套只读 + 源码跳转；非法 YAML 告警并自动 source；不新增第二套状态。
5. **自动保存**：沿用现有保存 path（`update_mind_space_note` / `expected_content_hash` / `expected_revision_id`），在工作区状态机加入 900ms 防抖、保存中串行、保存期间变更再次调度、关闭标签 / 窗口保护；不得绕开现有 CAS / Revision。现有 V1.1 草稿重启 / 外部编辑 / CRLF / 非法 YAML 语义保留。
6. **冲突**：复用现有冲突状态 / 本地草稿 / 服务器内容；补齐并排差异（变化片段 + 上下文、二次确认重载服务器、以服务器版本为基线保存、复制草稿）；不自动覆盖；正式实现明确结果未知 / 超时语义。
7. **格式操作**：移除常驻格式条；选区浮条 + `Aa` 菜单 + 快捷键（`⌘B / ⌘I / ⌘K / ⌘S` 等）；Undo / Redo 继续由 CM6 history 负责；列表续行 / Tab / Shift+Tab / IME / 粘贴保持。
8. **滚动 / 状态**：单文档滚动策略（避免外层正文 + 编辑器双滚动；注意长文档视口虚拟化正确性，必要时保留内部滚动并保护标题同步）；每标签每模式滚动 / 选区 / 草稿隔离；删除重复状态栏保存文案。

### 验收（R2）

- IME（中文组合输入）、Undo / Redo、列表续行、Tab / Shift+Tab、Markdown 粘贴、选区格式化、模式切换单 EditorView、光标 / 选区恢复、多标签草稿隔离。
- Frontmatter：正文编辑不改 Frontmatter 任一字节；属性编辑只改目标行；CRLF 保留；serde_yaml 序列正常；非法 YAML 完整源码 + 告警；外部 Obsidian 风格编辑与 CAS 冲突保持 V1.1 行为。
- 单实例切换 / 不丢滚动；关闭脏标签确认；保存中继续输入不丢内容；保存失败不假成功。
- 真实 Electron 验收，不以浏览器原型替代。

## R3 · Navigation & Action Simplification

### 范围与文件

- `src/mindspace/workspace.mjs`（工具栏、Tab、Explorer、对话框、Inspector 外壳）
- `src/mindspace/note-view.mjs` / `reader-view.mjs`（去除重复头部 / 状态）
- `src/mindspace/graph-view.mjs` / 新 `graph-layout.mjs`（可选模块，R4）
- `src/styles.css`

### 工作

1. 按 `action-inventory.md` 落地：删除 Tab `+`、工具栏搜索图标、保存 / 完成按钮、标题下重复路径 / 状态、底部状态栏重复；删除正文重复说明；保留现有 Import 资料入口归属（Explorer 更多或保留按钮，按产品授权确认；原型暂不展示）。
2. 工具栏模式段统一阅读 / 编辑 / 源码；保存状态单一来源；`Aa` 菜单 + 选区浮条；目录 / 更多 / Inspector 开关；面包屑仅 Space + 目录。
3. 响应式：`<=1100px` Explorer / Inspector 覆盖面板并默认收起；`<=720px` 收紧布局；不改变独立 BrowserWindow；保持菜单 / 键盘 /焦点管理。
4. **文件树操作（需要 Runtime 合同扩展）**：
   - 新增或复用 typed protocol 命令：创建文件夹、重命名节点 / 文件夹、移动节点 / 文件夹、删除节点 / 文件夹、列出文件夹、审计引用 / 迁移计划；每项带权限、CAS / Revision、冲突结果与失败语义；Renderer 不直接 `fs`。
   - 对话框：目标目录树 + 现场建子目录；重命名 / 移动 / 删除确认与错误状态；文件夹 / 标题变更对 Wikilink / Source / Obsidian 引用的审计与迁移计划；无法安全迁移时 fail clearly，部分失败不能伪报成功。
   - 根据产品决策确认删除是否保留（设计默认提供，正式范围需用户确认）。不得在未获 Runtime 授权情况下加入绕过写路径。
5. 同步更新产品帮助 / README / 契约文档；运行 arch gate，确保通用内核不引入 Coding / 产品语义。

### 验收（R3）

- Action Inventory 自动 / 手工核对：同一场景无重复主控件；960/1280/1600 无横向溢出；工具栏按钮均在视口；覆盖面板不挤压正文。
- Dashboard / Review / Maintenance / Import 现有功能回归；独立 MindSpace 窗口与聊天互不影响。
- 文件操作在隔离 HOME/Vault 的真实 Runtime 下验证创建 / 冲突 / 非法名称 / 权限拒绝 / 移动失败 / 文件夹重命名引用审计；外部 Obsidian 修改与 CAS 保持。

## R4 · Reader / Inspector Integration

### 范围与文件

- `src/mindspace/graph-view.mjs`、新 `graph-layout.mjs` / `graph-worker.mjs`（仅当有真实需要，不提前抽象）
- `src/mindspace/related.mjs`、`workspace.mjs` Inspector 部分
- `reader-view.mjs`（封面 / 目录 / 页码 / 资源打开）
- `styles.css`

### 工作

1. 图谱从确定性静态布局切换为力导向交互：真实 MKP / Relation / Wikilink / Source 投影不变；节点半径仅按连接数；默认隐藏标签；悬停名称 + 一阶邻居 + 边强调 + 其他淡化；点击选中 / Inspector；双击或键盘打开；滚轮缩放、平移、拖节点、搜索、筛选、颜色组、标签模式、力学、减少动效、全局 / 局部；设置可折叠；空 / 错误 / 降级状态。
2. 10k 节点：实现有界投影、Worker 布局、Canvas/WebGL 渲染、视口裁剪与 LOD、稳定停止；建立性能基准（主线程阻塞、帧耗时、收敛时间、内存、交互延迟）；若真实数据仍不足，先做规模门禁而不是夸大。
3. Inspector：保留 V1.1 实体去重；关联只列笔记实体、来源资料归来源 tab；局部图谱入口单个；图谱选中详情 + 打开；去重 / 空态 / 不可用目标不回归。
4. 阅读器：保持 PDF.js / 图片 / DOCX / TXT / OCR 真实组件；与 Markdown 图片 / 附件跳转统一打开资产并传页码；来源 tab 定位；不把原型模拟资料页带入生产。
5. 键盘 / 无障碍：图谱节点 roving tabindex / 方向键 / Enter / Space / Esc；aria、reduced motion、颜色对比；Inspector tabs / 按钮。

### 验收（R4）

- Real Electron + real Runtime 图谱：关系类型 / 方向 / Source 正确；悬停 / 选择 / 打开 / 缩放 / 平移 / 拖节点 / 搜索 / 设置 / 减少动效；10k 规模实际测得预算；不伪报。
- Inspector 去重 / 来源 / 历史回归；PDF / OCR 对照回归；Markdown 内附件 / 图片跳转可用。

## R5 · Real Electron & Obsidian Validation

- 使用隔离 `LEVELER_HOME` / Vault / profile / workspace + 真实 debug Runtime + 本地确定性测试 Provider（不使用真实用户 Vault / 密钥）。
- 必测矩阵：1600×1000 / 1280×800 / 960×600 × 浅 / 深色；复杂 Markdown fixture；含 serde_yaml 关系的笔记；Frontmatter 展开 / 源码 / 非法 YAML / CRLF；Obsidian 风格外部编辑 + CAS；冲突比较 / 重载 / 基线保存；文件树新建 / 重命名 / 移动 / 删除 / 权限 / 冲突；图谱全局 / 局部 / 悬停 / 键盘；Review 粘性操作回归；PDF / OCR / 图片 / TXT；独立窗口与聊天互不影响。
- 真实 Obsidian.app GUI 如环境可用：在隔离 Vault 验证 Properties / Wikilink / 外部修改 / 保存兼容；不可用则继续标记 `NOT_TESTED`，不得用文件级替代 GUI 验收。
- Windows / Linux 若未执行需明确标记未验；macOS only 证据必须表明范围。
- 证据：真实 Electron 截图、`acceptance.json`、日志、二进制 commit / version、噪声 / 失败分类；通过后才可进入 R6。

## R6 · Local Main Integration & Cleanup

- 仅在用户授权下合并 main / 提交 / 推送；保留独立分支 / worktree 时的 git 约束。
- 清理旧渲染 / 编辑 / 图谱旧路径及本次原型专用模拟分支（`simulate conflict` / `reset demo` / demo protected folder 等绝不进生产）；更新 README、设计参考、帮助文案、测试夹具。
- 全门禁：Desktop unit / lint / typecheck / build；真实 Electron acceptance；架构门禁 `./dev arch`；相关 Rust 回归；workspace gate（按改动影响）；确认无未跟踪 / 未使用 / 临时文件；保留已安装二进制规则（不擅自替换 `/opt/homebrew/bin/leveler`，不 Release）。
- 记录交付身份：提交 / tree、分支、测试证据 commit、是否合入 / 安装 / 发布、未验证项。

## 复用 / 退役清单

| 模块 | 处理 |
| --- | --- |
| `marked` 18 依赖与 `markdown.mjs` DOM allowlist writer | **复用并扩展**（R1）；不更换解析器栈 |
| `frontmatter.mjs` 行偏移 / 摘要 / 字段展示 | **复用接口，修复 / 替换解析校验逻辑**（R1/R2）；保留无损详情 |
| `editor-adapter.mjs` Editor Adapter 边界与 CM6 封装 | **复用并扩展 Live Preview / mode 视图**（R2） |
| `workspace.mjs` 保存 / CAS / 冲突 / 草稿 / Revision 路径 | **复用**；只增加自动保存调度与 UI 投影，不重写 Authority 集成 |
| `reader-view.mjs` / `pdf-reader.mjs` / OCR / PDF.js | **复用**；只调整入口与来源定位联动 |
| `related.mjs` 实体去重 | **复用**；分组职责微调 |
| `graph-view.mjs` 静态确定性布局（`layoutGraph`） | **退役 / 替换**为力导向 + 设置 / 悬停 / 键盘；`store.mjs` 的关系投影与过滤可复用 |
| 旧 `note-view` 常驻格式条 / 工具栏保存 / 完成 / 重复路径状态 | **退役**（R3） |
| `frontmatter.mjs` 启发式缩进解析缺陷路径 | **退役**（R1） |
| 原型模拟：`simulate conflict`、`reset demo`、PDF 示例页、演示 `05-Navigation` 锁定、演示 localStorage 写入 | **禁止进入生产**；仅测试 / 本地调试标记场景 |
| 既有 V1.1 冲突比较 / 草稿恢复 / 注入 / 错误语义 | **保留**；R2 仅增强展示与自动保存交互 |

## 新增依赖 / 许可证 / 安全

| 项 | 评估 |
| --- | --- |
| highlight.js | BSD-3-Clause；离线打包 / 子集懒加载；更新 THIRD_PARTY_NOTICES、lockfile；无远程请求 |
| yaml | ISC；仅解析 / 校验 / 投影，不重写原始 YAML；注意大 YAML / alias / anchor 资源限制（有界输入） |
| marked / CodeMirror | 已在依赖，无新增；保持版本锁定 |
| 不新增 | 正则渲染器、第二套编辑器、富文本引擎、独立图数据库、CDN 资源、遥测 |

**Electron CSP / 安全**：正式窗口保持 `contextIsolation`、受限 preload、资源本地协议；新增依赖不打开 `nodeIntegration`；不使用 `innerHTML` 处理模型 / 用户内容（highlight.js 自身 token span 除外并只对已转义文本）；外部链接仅 http/https 且经系统 / safe window；附件 / 图片只接受授权 Vault 路径；错误向外不暴露路径 / 堆栈 / SQL / 内部主机；数据写入只走 Runtime typed protocol。

## 与 Obsidian 的兼容边界

- 已有 Frontmatter：保持字节（顺序、注释、引号、数组、多行、未知字段、CRLF）；`mkp_*` 由 Runtime 管理；Obsidian Properties 视为普通 YAML 读写兼容。
- 文件级外部修改：watcher / reconcile 仍由 Runtime 完成；前端不直接读盘；冲突走 CAS。
- Wikilink：保持标题 / 别名 / 路径 / `#heading` 语义兼容；重命名 / 移动必须审计链接与来源，不可盲目改写外部引用。
- 真实 Obsidian.app GUI 验收若未执行，报告保持 `NOT_TESTED`；不宣称 UI 在产品内直接嵌入 Obsidian 或复制其全部行为。

## 测试与质量策略

| 层 | 测试 |
| --- | --- |
| 单元 / DOM 合同 | `markdown` token → DOM allowlist、安全 / 照片 / 链接 / 表格 / 代码复制 / 任务；`frontmatter` 字段偏移 / CRLF / serde_yaml / 非法 YAML / 值格式化；`editor` 隐藏区间守卫 / 标题同步 / 格式操作；`graph` 布局 / 筛选 / 邻居 / 标签策略（纯函数部分） |
| 组件 / 页面 | 新增 / 修改交互通过 DOM 行为断言（非像素）：三模式共享、自动保存状态机、冲突、文件树菜单 / 对话框、Inspector、TOC / 查找 |
| 集成 | 隔离真实 Electron + real Runtime：现有 V1.1 68 / UI V1 104 / UX 42 / final visual 15 套件回归 + 新复杂 Markdown / 文件操作 / 图谱矩阵 |
| 安全 | 恶意 Markdown / URL / 图片路径 / HTML token / 超长内容 / 非法 YAML；不执行脚本 / 不越界读文件 / 不泄漏凭据 |
| 性能 | 10k 图谱真实基准（Worker / Canvas 或 WebGL）；长 Markdown 输入 / 滚动输入延迟；自动保存并发不堆积请求；定义预算并由测量验证 |
| 架构 | `./dev arch` / workspace check / 依赖方向：通用内核无产品语义、Renderer 不直接写 Vault、无第二真相源 |

## 风险与缓解

| 风险 | 缓解 |
| --- | --- |
| Live Preview 装饰每键全量重建造成长文输入卡顿 | 使用 Markdown syntax tree + 视口范围 / 增量 StateField；建立输入延迟基准；不把预览 HTML 写回文档 |
| Frontmatter 解析器替换影响 V1.1 无损语义 | yaml 仅做校验投影，原始偏移替换保持；保留 V1.1 全部回归夹具（CRLF、非法 YAML、外部编辑） |
| 自动保存与 Runtime CAS / 超时交错 | 单飞保存队列、快照保存、冲突暂停、结果未知不重试覆盖；前端不伪造成功 |
| 文件重命名 / 移动破坏 Wikilink / Source | Runtime 迁移计划 + 引用审计；无法安全迁移时明确失败；原型不做真实链接改写 |
| 图谱 10k 性能 / 主线程阻塞 | 真正的 Worker + Canvas/WebGL + 有界查询 + LOD；规模门禁；不以原型性能替代 |
| Electron 内容安全 / 依赖膨胀 | 本地资源 + CSP + 依赖评估 / 子集打包 + security review；不引入远程资源 |
| 新旧 UI 并存导致双真相 | 所有视图共享同一 Markdown 文档与 Runtime 状态；小步 R1–R4 在分支 / 开关下迁移，R6 删除旧路径 |
| 真实 Obsidian GUI 不可得 | 明确 `NOT_TESTED`，只宣称已完成文件级兼容与真实 Electron 证据 |

## 启动前置条件（用户确认）

1. 确认 v0.3 设计方向（见 `design-decisions.md` 的「仍需用户确认的取舍」）。
2. 明确是否本期同时扩展 Runtime 受控文件操作协议（R3 删除 / 移动 / 重命名所需权限与迁移审计）；若不允许，R3 只能先交付只读文件树与 UI 收敛，文件写操作移至后续。
3. 明确是否批准新增 `highlight.js` 与 `yaml` 依赖及其许可证审查。
4. 明确真实 Obsidian.app GUI 验证环境；不可用则继续 `NOT_TESTED`。
5. 获准后从最新 main 创建正式实现分支，按 R1→R6 小步实施与验收；不直接复用原型代码进生产。
