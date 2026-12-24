# 当前 CodeMirror 编辑体验缺口

## 当前实现基线（必须继承）

- `mindspace/editor-adapter.mjs`：业务层仅通过 Editor Adapter 使用 CodeMirror 6；`EditorView` / `EditorState` / `Decoration` / `Compartment` 全部封装在模块内。
- V1.1 已实现：Frontmatter 默认折叠摘要、展开原始属性、`正文 / 完整源码` 视图切换、选区守卫、非法 YAML 保留完整源码与告警、正文 / 源码属性保存、CRLF 保留、外部 Obsidian 风格编辑与 CAS 冲突、重启草稿恢复。
- `workspace.mjs`：Revision / CAS 保存、草稿、冲突比较、重载、跨标签 / 重启恢复。
- **以上数据与安全语义是基线，不在 v0.3 重新实现。**

## 真实 Electron 证据

- `screenshots/current-electron/current-edit-light-1280.png`
- `evidence/current-electron-v1-1/v11-frontmatter-after-light-1280.png`（折叠摘要正常时的形态）
- `evidence/current-electron-v1-1/v11-frontmatter-expanded-light-1280.png`
- `evidence/current-electron-v1-1/v11-frontmatter-source-light-1280.png`
- `current-electron-final-visual/markdown-edit-light-960.png`（960 下同样被强制完整源码）

## 缺口清单

| ID | 问题 | 证据 / 源码 | 用户影响 | v0.3 设计 |
| --- | --- | --- | --- | --- |
| E01 | **编辑模式默认不是打开笔记的入口**：点击文件先进入只读，再点工具栏 `编辑`；结束后点 `完成`，保存点 `保存修改` | `workspace.mjs:3150-3195`；`current-read` / `current-edit` | 阅读 → 编辑 → 保存 → 完成四步，笔记像文档管理后台而不是写作工具 | 点击笔记直接进入可编辑文档；停止输入自动保存；工具栏只显示保存状态；`⌘S` 立即保存 |
| E02 | **真实关系笔记被迫完整源码**：前端校验器拒绝 Runtime 零缩进 YAML 序列，`valid=false` 后 `setNoteMode` 强制 source；用户看到原始 `---` / `#` / `##` 与大量未渲染 Markdown | `frontmatter.mjs:286-330`；`editor-adapter.mjs:338,391,427,528+`；`current-edit-light-1280.png` | 无法正常编辑含托管关系的笔记；视觉上退化为源码编辑器 | 解析器支持零缩进序列；合法 Frontmatter 折叠；只有真正非法 YAML 才回退源码 + 告警 |
| E03 | **标题重复且不可编辑**：外层 `h1.ms-doc-title` 来自节点元数据；编辑器文档内仍有 `# 标题`；外层标题没有输入能力 | `note-view.mjs:61-68`；`current-edit-light-1280.png` 可见两层「产品架构」 | 上下两个标题；想改标题只能去源码改 H1 或元数据；双真相 | 内联标题编辑首个 H1，同时在同一次文档编辑同步 `mkp_title`；正文编辑 / 阅读隐藏 H1，源码模式展示全部；同一份 Markdown 原文 |
| E04 | **没有 Live Preview**：编辑器只有 CM6 Markdown 语法着色；非活动行仍是 `**bold**`、`##`、`[...](...)`、`[[...]]` 原文 | `editor-adapter.mjs` 仅 `syntaxHighlighting`；`current-edit` | 写作与阅读割裂；用户必须切模式才能看到排版 | 原始文档不变；非活动行通过 Decoration 渲染标题 / 强调 / 删除线 / 行内代码 / 引用 / 列表符号 / 链接 / Wikilink；活动行保留可编辑原文 |
| E05 | **Properties 只能看摘要，不能就地修改**：V1.1 折叠卡是只读 chips；修改自定义字段必须展开原始 YAML 或切完整源码 | `editor-adapter.mjs:90-160`；`v11-frontmatter-after` | 用户要改 author / tags 等常用属性需面对 YAML 语法 | 标题下折叠 Properties；展开后自定义单行可编辑（只替换原行值）；托管字段只读；多行 / 嵌套标记「源码编辑」 |
| E06 | **格式工具栏常驻且低效**：B / H / `[[ ]]` / `` ` `` 固定在正文上方；提示「Markdown · ⌘S 保存」；缺斜体 / 删除线 / 引用 / 列表 / 任务 / 链接 / 代码块 | `note-view.mjs:100-126`；`current-edit-light-1280.png` | 写作界面被管理按钮占据；能做的格式却很少 | 移除常驻大格式条；选中文本出现紧凑选区浮条（B / I / Code / Link / Wikilink）；工具栏 `Aa` 菜单提供完整格式 + 撤销 / 重做；快捷键保留 |
| E07 | **无自动保存**：输入后一直是「● 未保存」，必须点保存；切标签 / 关闭有草稿确认 | `workspace.mjs:3152-3165`；`note-view.mjs` | 写作节奏被打断；忘记保存风险 | 900ms 防抖自动保存；工具栏状态 `未保存 / 保存中… / 已保存 / 保存冲突`；切标签与关窗仍保留未完成保存保护 |
| E08 | **代码块编辑无结构辅助**：CM6 无嵌套语法高亮；长文档编辑区固定高度内部滚动，外层正文还可能滚动 | `editor-adapter.mjs` + `styles.css:5203` | 代码块内仅单色；滚动容器割裂 | 原型 Live Preview 对代码块内容使用等宽 / 代码底色；单一文档滚动；正式实现用 Markdown syntax tree + 视口范围装饰控制性能 |
| E09 | **选区 / 模式切换未定义连续性契约**：阅读与编辑切换基于 `bumpView` 重建 DOM；无统一光标 / 选区恢复验证 | `workspace.mjs:setNoteMode`；`note-view.mjs` | 模式切换后上下文丢失风险 | 单 `EditorView` 持久化；每标签保存 `EditorState` 与滚动；三模式切换保留光标 / 选区 / 滚动；原型已验证同一 DOM 节点不重建 |
| E10 | **窄窗口编辑被侧栏挤压** | `current-electron-final-visual/markdown-edit-light-960.png` | 960 下编辑列宽被 Explorer 与 Inspector 压缩 | `<=1100px` 侧栏变覆盖面板，默认收起；编辑列宽保持约 756px |

## 必须保留的编辑 / 安全契约

1. **同一份原始 Markdown**：Frontmatter 折叠、Live Preview、完整源码、阅读渲染全部来自同一字符串；不得将 Markdown 转成 HTML 作为持久化权威。
2. **Frontmatter 无损**：`updateFrontmatterField` 只替换目标字段值所在跨度；`updateTitle` 同一次编辑更新首个 H1 与 `mkp_title`；未触碰字节（顺序、注释、引号、单双引号、数组、多行块、非 ASCII、未知字段、CRLF）逐字节保持。原型 CRLF 单测见 `evidence/logs/prototype-frontmatter-crlf-unit.log`。
3. **保护隐藏区间**：正文模式隐藏 Frontmatter 与 H1；光标 / 选区不能进入隐藏区间；`⌘A` 仅选择正文；在正文起点 Backspace 不删除 H1 / YAML；隐藏区间上的文档修改事务被拒绝。
4. **非法 YAML**：不静默折叠；不重写；切换编辑时强制完整源码并明确告警；读取模式不把原始 YAML 冒充正文渲染（显示告警 + 完整原始 Markdown）。
5. **保存边界**：原型仅演示状态；正式实现继续经 `update_mind_space_note` 发送完整原文 + `expected_content_hash` + `expected_revision_id`，由 Runtime 校验 / Revision / CAS / KnowledgeCommitAuthority 结算。
6. **AutoSave 与冲突**：自动保存同一时间只允许一个保存请求；保存期间继续输入时，已发送快照成功后本地仍保持 dirty 并再次调度保存；冲突时暂停自动保存、保留草稿、不覆盖任何一方；用户显式「比较差异」后才可选择以服务器版本为基线保存或重新加载服务器版本（后者需二次确认丢弃本地草稿）。
7. **关闭保护**：关闭有未保存修改 / 冲突 / 保存中请求的标签，提示保存并关闭 / 放弃 / 取消；保存冲突时不关闭标签。

## 原型验证覆盖

| 能力 | 验收点 | 结果 |
| --- | --- | --- |
| 直接编辑 / 自动保存 | 打开即 edit、Live Preview 隐藏 Frontmatter / H1、停止输入后已保存、`⌘S` 立即保存 | PASS |
| 标题 / Properties | 标题同步 H1 + `mkp_title`；author / tags 只改目标行；多行跳源码 | PASS |
| 选区保护 | 起点 Backspace / `⌘A` 替换正文后 Frontmatter 与 H1 保持 | PASS |
| IME / 快捷键 | CDP 组合输入提交、撤销 / 重做、列表续行、Tab / Shift+Tab、Markdown 粘贴、选区加粗 | PASS |
| 模式 / 标签连续性 | 同一 `.cm-editor` 节点；模式切换选区保持；多标签草稿隔离；阅读滚动恢复 | PASS |
| 冲突 | 模拟外部修改 → 自动保存冲突 → 草稿保留 → 差异对比（仅变化片段 + 上下文）→ 保留草稿基线保存 / 二次确认重载服务器 | PASS |
| CRLF | 单行属性与标题编辑保持 `\r\n` 与其余字节 | PASS（Node 单测日志） |

完整 95 项结果：`evidence/prototype/acceptance.json`。
