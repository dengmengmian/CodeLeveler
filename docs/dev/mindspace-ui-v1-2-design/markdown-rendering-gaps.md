# 当前 Markdown Renderer 缺口

## 审计范围

- 解析：`products/codeleveler/desktop/src/markdown.mjs`（`marked` 18 `marked.lexer` + DOM allowlist writer）。
- 阅读入口：`products/codeleveler/desktop/src/mindspace/note-view.mjs` 的阅读分支。
- Frontmatter 剥离：`mindspace/frontmatter.mjs` + `mindspace/store.mjs` 的 `stripMarkdownFrontmatter`。
- 样式：`desktop/src/styles.css` 的 `.ms-doc-body` / `.markdown-*`。
- 对照证据：`screenshots/current-electron/current-read-light-1280.png`、`current-read-dark-960.png`、`current-edit-light-1280.png`；真实 Electron 复验 `evidence/current-electron-final-visual/markdown-read-*.png`。

## 一、根因：Frontmatter 校验器拒绝 Runtime 的合法序列格式

Runtime 使用 `serde_yaml` 序列化托管 Frontmatter，块序列与父键同列（零缩进）：

```yaml
mkp_relations:
- id: rel_01
  type: supports
  target: nd_target
  status: active
  sources:
  - src_01
```

当前 `frontmatter.mjs`：

- `consumeIndented`（约 286 行）只收集下一行以空格 / Tab 开头的行；`- id:` 位于第 0 列，直接退出。
- `parseMapping`（约 310 行）随后把 `- id: …` 当成新的顶层字段，`topLevelKey` 失败 → `invalid_line: 第 N 行不是有效的 key: value 字段`。
- 结果 `valid=false`，`stripMarkdownFrontmatter` 在 `store.mjs:380` 不剥离 YAML；阅读模式把 YAML 文本交给 Markdown 渲染，出现段落 + 列表形式的原始 YAML，并因首元素不是 H1 未触发 `note-view.mjs:204-206` 的重复 H1 去除，H1 又显示一次。

可复现日志：`evidence/logs/current-frontmatter-serde-repro.log`（`valid=false, error=invalid_line, strip_removed_frontmatter=false`）。

**修复方向**：解析必须是 YAML 语义 / 完整行扫描，而不是「只有缩进行才属于上一字段」的启发式；原型使用 `yaml` 做合法性 / 投影、用原始行扫描做字段跨度；v0.3 fixtures 全部改写为 Runtime 零缩进序列回归样本。

## 二、语法与交互支持矩阵

| 语法 / 能力 | 当前真实 Electron | 源码位置 / 现象 | 影响 | v0.3 / 正式目标 |
| --- | --- | --- | --- | --- |
| H1–H6 | 基础 HTML 标签可用 | `markdown.mjs:56` | 无 id / 锚点 / TOC；含 YAML 泄漏时重复 H1 | 正常渲染 + 唯一 slug id + hover 锚点 + TOC；隐藏与内联标题重复的首个 H1 |
| 段落 / 软硬换行 | 基础可用 | `marked.lexer({gfm:true,breaks:false})` | 中文长段落无排版优化 | 15px / 1.78 行高，段落间距 14px |
| 粗体 / 斜体 / 删除线 | 可用 | `markdown.mjs:62` | 字体权重与间距普通 | 650 权重、删除线弱化色 |
| 行内代码 | 可用 | `markdown.mjs:64` | 与正文对比弱；长 token 可能溢出 | 圆角描边底，`pre-wrap + overflow-wrap:anywhere` |
| 有序 / 无序 / 嵌套列表 | 递归可用 | `markdown.mjs:74-83` | 列表项 marker 与段落圆点对比弱 | 独立列表间距、marker 弱化、嵌套缩进 |
| 任务列表 | 仅文本前缀 `☑ / ☐` | `markdown.mjs:78` | 不是可访问复选框；状态不可读 | 阅读显示真实禁用 checkbox + `aria-label`；编辑 Live Preview 保留原文 |
| 引用 / 嵌套引用 / 分隔线 | 可用 | `markdown.mjs:69,72` | 嵌套层级对比弱 | 左侧 2px 边线 + 嵌套弱化 |
| 代码块 / 语言标识 | **不支持语言标签** | `markdown.mjs:68-72` | 无高亮、无复制；长代码只能整页滚动 | 语言标签 + highlight.js + 复制 + 代码块内部横向滚动 |
| GFM 表格 | 基础 table 包装 | `markdown.mjs:82-84` | 无文档级容器样式；长单元格 / 长表布局未专门验收 | `md-table-scroll` 独立横向滚动；圆角边框；表头底色；单元格可换行 |
| 标准链接（http/https） | 可用 | `markdown.mjs:85-87` | 外部链接是 button 样式而非 `<a>`，右键 / 复制链接体验差 | 外部安全链接渲染真实 `<a target=_blank rel=noopener noreferrer>` |
| 标题锚点 `#target` | **不可点击** | `fileDestination` 拒绝 `#` 开头 | 文档内跳转失败 | 内部锚点按钮，滚动到 heading；Wikilink `#heading` 同样支持 |
| 相对 Markdown / 文件链接 | **只 Toast** | `note-view.mjs:199-203` | 用户看到链接但打不开目标笔记 / 附件 | 解析 Vault 相对路径 → 打开对应笔记 / 资料 |
| 图片 | **只显示 `[图片：alt]` 文本** | `markdown.mjs:89-96`，note-view 未传 `onImage` | 文档内图片完全不可见 | 本地图片 `<figure>` + 图注 + 点击 Lightbox + 缺失可见占位；拒绝远程 / 危险路径 |
| Wikilink | 可用 | `markdown.mjs` + `openWikilink` | 缺失目标只 Toast；无 aliases 样式区分 | 内联链接样式；缺失目标显著区分并提示；支持 `#heading` / alias |
| 原始 HTML | 安全作为文本 | `markdown.mjs:98` | 正确（无 XSS） | 保持不把 HTML 送入解析器 / innerHTML；原型明确作为文本显示 |
| HTML 实体 / 转义 | 安全解码 | `decode` | 基础可用 | 保留解码与转义 |
| GFM 自动链接 / 删除线 | 部分可用 | marked GFM | 未样式化 | 统一外部链接样式 |
| 数学公式 / Mermaid / 脚注 / 自定义容器 | **不支持** | 无 token 分支 | 会作为普通文本显示；不能宣称支持 | 明确为未实现 / 后续扩展，样例中仅以文本存在 |
| 文档内搜索 | 无阅读内查找（仅 Explorer / 会话搜索） | note-view | 长文无法查找 | `⌘F` 文档查找：阅读高亮 + 编辑选区 |
| 目录 / 标题定位 | 无 | — | 长文导航只能手动滚动 | 工具栏目录弹层 + 锚点 |
| 图片放大 | 无（图片本身不显示） | — | — | Lightbox，Esc 关闭，± 缩放，焦点回到触发器 |
| 阅读位置恢复 | V1.1 未建立每标签阅读滚动恢复 | workspace tabs | 切 Tab / 模式后回到顶部或丢失上下文 | 每标签 / 每模式保存并恢复滚动位置 |

## 三、排版缺口

| 项目 | 当前 `.ms-doc-body` | v0.3 原型 |
| --- | --- | --- |
| 正文字号 / 行高 | 14px / 1.9 | 15px / 1.78（中文长文更紧凑清楚） |
| 阅读列宽 | max-width 790px，padding 42px | max 820px 容器，padding 32px；内容列约 756px |
| 标题层级 | h1 25 / h2 19 / h3 16 / h4–h6 14 | h2 22 + 下边线 / h3 17 / h4 15 / h5 14 / h6 12.5 弱化 |
| 段落 / 列表间距 | p 13px，li 4px；h2 30/10 | p 14px，li 4px，列表独立 margin，h2 34/12，h3 26/8 |
| 行内代码 | 12px `.ms-doc-body code`，背景 code-block | 12.5px + 边框 + 圆角 + 可换行 |
| 代码块 | 14×16 padding，单色 pre，无头部 | 语言头 + 复制 + 高亮 + 内部横向滚动 + 12.5px/1.65 |
| 表格 | 全宽、细边框；无横向滚动专属容器 | 圆角包装、横向滚动、表头底色、hover 行、单元格最大宽度 |
| 图片 | 无 | figure、图注、圆角、点击放大 |
| 引用 | 3px 左边框 | 2px 边线 + 嵌套层级 + 段落紧凑 |
| 长链接 / 长代码 | 正文溢出规则粗 | `overflow-wrap:anywhere`；代码块不折行、内部横滚 |

## 四、安全边界审计

| 输入 | 当前实现 | 风险判断 | v0.3 / 生产约束 |
| --- | --- | --- | --- |
| 原始 HTML | 文本节点输出 | 无 XSS | 保持文本节点；不得对模型 / 用户内容使用 `innerHTML`（原型仅静态常量 / highlight.js 自身输出例外） |
| 链接协议 | http/https 允许（但为 button）；其他拒绝；相对路径有限 | 低；但缺导航 | http/https → `<a rel=noopener noreferrer>`；拒绝 `javascript:` / 带凭据 URL；相对链接只解析受控 Vault 路径 |
| 图片 | 占位，不加载 | 无远程泄漏 | 只从受控本地 Asset 映射加载；禁止绝对路径 / `..` / 远程 URL；缺失显式占位 |
| 附件 | Wikilink 打开 Runtime Asset | 安全 | 相对附件路径同样经 Runtime Asset 授权；不直接读文件系统 |
| 代码高亮 | 无 | — | highlight.js 只作用于已转义 code 文本，再插入自身 token span；语言 allowlist |
| 原型 WYSIWYG | — | — | 不以 HTML 为真源；所有输出从原始 Markdown 重新渲染 |

## 五、v0.3 原型实际验证结果

- 复杂样例阅读：h2=6、h3=3、h4=1、h5=1、h6=1、无重复 h1；嵌套列表 24 项；任务清单 3 个复选框 `[true,false,true]`；3 个代码块全部高亮并可复制；短表不滚动、长表内部横向滚动（`scrollWidth > clientWidth`）；图片 1200×680 以 1.76 比例加载；缺失图片占位 1；缺失 Wikilink 1；无 `<script>` 注入；外部链接 `target=_blank rel=noopener noreferrer`；页面无横向溢出。
- 全部证据见 `evidence/prototype/acceptance.json` 的 `commonmark_gfm_reading` 与 `screenshots/v03-read-*`、`v03-table-code-*`。
