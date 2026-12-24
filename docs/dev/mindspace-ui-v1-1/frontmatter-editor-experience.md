# Markdown Frontmatter 编辑体验

## 设计目标与边界

- 默认编辑正文：前端仍把**完整原始 Markdown**作为唯一文档保存在 CodeMirror 6 中；只通过 CodeMirror 的视图层 `Decoration.replace`/`Decoration.widget` 折叠 Frontmatter 并显示只读属性摘要。**不删除、不拆出、不重新序列化 YAML**。
- 高级完整源码：格式栏提供显式「正文 / 完整源码」切换（`完整源码` 按钮/ `data-frontmatter-view="source"`）；源码模式展示并允许编辑包含 Frontmatter 的完整 Markdown。
- 用户主动展开：摘要卡的「展开属性」移除折叠替换、保留摘要标题在 Frontmatter 原始行上方；可再次「收起属性」。
- 区分三类信息：
  - MindSpace 管理字段（`mkp_*`）：只读摘要 chip（`data-field-managed="true"`），默认不提供随意编辑表单；完整源码模式仍可高级编辑，由 Runtime 校验身份/元数据漂移；
  - 用户自定义属性：摘要 chip（`data-field-managed="false"`，如 `author`/`tags`/`summary`/`custom-quote`/`unknown_flag`），源码或展开后可编辑；
  - 普通 Markdown 正文：默认正文视图直接编辑。
- 数据保存边界不变：UI 仍发送完整 Markdown 给 `update_mind_space_note`，携带 `expected_content_hash` + `expected_revision_id`；Vault 写入、校验、Revision、CAS 全由 Runtime/KnowledgeCommitAuthority 完成。

## 实现

### 1. `src/mindspace/frontmatter.mjs`（纯只读解析）

- `locateFrontmatter(raw)` 与 Runtime `split_frontmatter` 对齐：仅当首行（去 CR）为 `---` 时识别；缺少闭合 `---` 返回 `unclosed`；所有偏移均为**原始字符串偏移**（保留 `\r\n` 字节，不归一化换行）。
- `parseFrontmatter(raw)` 返回 `{ hasFrontmatter, valid, error, errorMessage, start, openLineEnd, end, bodyStart, raw, yaml, fields, managed, custom }`。
- 保守校验常见 YAML：顶层 `key: value`、注释、空白/空 Frontmatter、引号（含多行引号）、流式 `[]/{}`（跨行括号平衡）、块标量 `|`/`>`、块序列/映射、非 ASCII、未知自定义字段；对无法安全解析的情况返回明确错误码/文案，不尝试修复或重写。
- `summarizeFrontmatter(info)` 产出计数与摘要 chips；内部只读，无 DOM、无运行时依赖。

### 2. `src/mindspace/editor-adapter.mjs`（CM6 视图层封装）

- 新增 vendor 导出（`StateEffect`、`StateField`、`Decoration`、`WidgetType`；由 `scripts/build-vendor.mjs` 重新打包 `src/vendor/codemirror6.mjs`），业务页面不接触 CodeMirror 内部类型。
- `StateField` 按当前文档构建 `DecorationSet`：
  - 合法 + 正文模式 + 折叠：`Decoration.replace({ block: true, widget: SummaryWidget }).range(0, info.bodyStart)`；
  - 合法 + 正文模式 + 展开：`Decoration.widget({ block: true, side: -1 })` 显示可收起摘要卡，原始 YAML 行可见可编辑；
  - 合法 + 源码模式：无任何折叠装饰；
  - 非法/未闭合：强制显示完整源码并在顶部插入告警 widget（`role="alert"`，明确「已保留完整源码，未修改原始内容」），正文切换禁用。
- `EditorState.transactionFilter` 游标守卫：折叠时任何落入 Frontmatter 范围的选区都被夹回 `bodyStart`，避免普通正文编辑/键盘移动误入隐藏 YAML 改写身份。
- 适配器 API 增量：`setFrontmatterView('body'|'source')`、`setFrontmatterExpanded(bool)`、`getFrontmatterState()`；mount 参数接受 `frontmatterView` 与 `onFrontmatterStateChange`。进入/退出编辑模式时 `workspace.mjs` 将每笔记视图重置为默认「正文」。
- 非法 YAML 被检测后自动切换到完整源码视图；修复后保持源码，直至用户显式切回正文。

### 3. `note-view.mjs` / `workspace.mjs` / `store.mjs`

- 编辑格式栏新增「正文 / 完整源码」切换；状态栏/`data-frontmatter-view`/`data-frontmatter-state` 驱动无障碍与测试。
- 阅读模式 `stripMarkdownFrontmatter` 改用同一只读解析器：仅当存在合法托管 `mkp_*` 字段时剥离开头 Frontmatter（即使前面含注释或自定义字段），仅自定义属性的 Frontmatter 仍按既有契约保留渲染。
- `main.cjs` 渲染资源白名单新增 `mindspace/frontmatter.mjs`、`mindspace/related.mjs`（否则 Electron 自定义协议 404；同源白名单测试保持通过）。

## 无损验证（真实 Electron）

| 场景 | 断言与结果 |
| --- | --- |
| 默认正文视图 | `.cm-content` 不含 `mkp_version`/注释，摘要卡显示 `Frontmatter · MindSpace 元数据 8 · 自定义属性 5`、`author: 张三` 等；`正文` active / `完整源码` inactive；PASS |
| 展开/收起 | 展开后原始 YAML 可见且仍处于正文视图；收起后重新折叠；PASS |
| 完整源码模式 | 全部原 Markdown（含注释、未知字段、多行标量）可见；`完整源码` active、无摘要 widget；PASS |
| 折叠游标守卫 | 折叠下 `Cmd+Up` + 输入插入发生在正文，Frontmatter 仍隐藏且完整；撤销后恢复；PASS |
| 正文修改无损 | `编辑验收笔记` 修改正文保存后，保存文件前缀与原始 Frontmatter 逐字节相同（顺序/注释/引号/数组/多行/非 ASCII/未知字段全保留），正文包含追加文本；`content_hash` 与 `current_revision_id` 变化；PASS |
| 源码手改属性 | 源码模式在 `author` 行追加实现注释保存后，除该行外所有字节与正文保持，YAML 仍合法；PASS |
| CRLF | 展开折叠后修改正文保存，Frontmatter 原字节（含 `\r\n`）逐字节保留，文件仍含 `\r\n`；PASS |
| 非法 YAML | `title: "unterminated` 被识别，完整源码可见、告警明确、`正文` 按钮禁用；执行期间磁盘文件字节未变；PASS |
| 无 Frontmatter 草稿 | 源码模式删除全部 Frontmatter 后，摘要/告警 widget 消失，`data-frontmatter-state="none"`；未保存草稿丢弃路径正常；PASS |
| 草稿重启 | 编辑折叠视图下输入草稿，退出重启后仍折叠恢复草稿，保存后 Frontmatter 原字节与正文草稿均在，YAML 合法；PASS |
| 外部编辑/CAS | 外部（Obsidian 风格）修改 Frontmatter 后重新打开显示新属性；再保存正文保留外部修改；脏草稿并发外部修改触发 CAS 冲突、Vault 保留外部版本、本地草稿保留、重新加载后阅读视图干净；PASS |

## 限制与说明

- 解析器是面向前端安全展示的保守行级校验器，不是完整 YAML 1.2 引擎；遇到无法确定的复杂 YAML 结构会安全降级为「显示完整源码并告警」，不会重写文件。合法但极端 YAML 写法可能被保守标记，可点击告警/源码继续查看编辑。
- 插入的新行换行符由编辑器输入决定（在 CRLF 文件中新键入的换行可能是 LF）；既有字节（尤其 Frontmatter 与未修改正文行）不改写。
- 摘要中的属性 chip 为只读概览；编辑自定义属性通过展开或完整源码模式完成，不新增第二套属性表单状态。
