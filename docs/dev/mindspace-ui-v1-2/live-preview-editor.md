# Live Preview Editor

## 结论

R2 已在正式产品中实现**默认直接编辑**：打开笔记进入单一 CodeMirror 6 文档视图，Live Preview 仅隐藏 frontmatter 与首个 H1 的源码标记，正文仍是原生 Markdown 编辑；阅读、编辑、源码三模式共享同一文档真源，不新增 HTML 富文本真源。真实 Electron 验收覆盖默认直接编辑、隐藏 YAML/H1、Live Preview 装饰、源码模式完整原文、选区保护、IME composition、Undo/Redo、列表续行与格式浮条。

## 实现

- **单一编辑内核**：`editor-adapter.mjs` 基于 vendor CodeMirror 6，模式切换复用同一 `EditorView`、每标签独立 `EditorState`；不销毁重建；`setFrontmatterView` 用 Compartment 重配。
- **Live Preview**：`StateField` + `Decoration` 隐藏/样式化标题、强调、删除线、行内代码、Wikilink/链接、列表/任务标记、引用标记；仅当处于 BODY 且 frontmatter 合法时生效；源码模式或非法 YAML 直接 `Decoration.none`，完整展示原文。点击链接/Wikilink 可打开对应目标。
- **标题**：正文上方内联 H1（不是另一份正文），`contenteditable` 处理 IME composition、Enter 聚焦正文、Esc 还原、粘贴清洗；提交通过 `updateTitle` 同时更新文档 H1 与 `mkp_title`，一次 `applyDocument` 更新，不产生第二次保存。
- **选区与受保护区**：Transaction filter 阻止普通编辑跨入 frontmatter 范围；折叠/键入塌陷过滤器防止不小心修改受保护区；选区 retarget 保持光标；`typingCollapseFilter` 处理折叠选择。程序化 `applyDocument` 计算最小 diff 并绕过保护（仅用于已验证的标题/属性内部更新）。
- **Properties**：折叠 `<details>`；托管字段只读带“托管”标记；自定义 scalar/flow-array 输入提交只替换目标原始值跨度；多行/嵌套/复杂字段提供「源码编辑」跳转到对应行；错误内联显示。
- **键盘与格式**：`format(kind)` 支持 bold/italic/strike/code/heading/quote/bullet/ordered/task/link/wikilink/codeblock；选区浮条（Bold/Italic/code/wikilink/Aa 菜单）；`⌘S` 立即保存；`⌘F` 文档查找；Undo/Redo 由 CM6 history；列表 Enter 续行、空项退出、Tab/Shift+Tab 缩进；粘贴清洗标题。
- **滚动恢复**：阅读位置、编辑状态、标签切换后恢复；滚动监听在销毁时释放。
- **非法 YAML 保护**：BODY 不可用，编辑器显示完整源码 + `FrontmatterWarningWidget` 警告，不隐藏内容、不丢字节。

## 验证（真实 Electron 63 项中相关）

| Check | 证据 |
| --- | --- |
| `default_direct_edit_hides_serde_yaml_frontmatter_and_duplicate_h1` | mode=edit, source=body, fmState=valid；YAML 与内部 H1 不可见；Properties 存在；无保存按钮；模式按钮 阅读/编辑/源码 |
| `live_preview_applies_view_only_markers_on_non_active_lines` | h2=1、strong=1、list=7、code=4 等视图装饰只影响显示 |
| `keyboard_undo_redo_selection_bubble_and_list_continuation` | selectionBarVisible=true, boldApplied=true, 列表续行尾部正确，Undo/Redo 状态 |
| `ime_composition_input_commits_cleanly` | supported=true, ok=true（Chromium composition 事件路径） |
| `source_mode_shows_full_raw_markdown_with_frontmatter_and_h1` | 完整 `---`、frontmatter、`# 标题` 原文 |
| `fold_selection_guard_keeps_frontmatter_and_crlf_bytes_exact` | CRLF 与 frontmatter 尾部字节不变 |
| `property_edit_replaces_only_target_line_with_crlf_and_order_preserved` | 只改目标行 |
| `inline_title_syncs_h1_and_mkp_title_in_one_document_update` | 两处标题一致更新 |

## 说明与限制

- `ime_composition_input_commits_cleanly` 使用 CDP/Chromium composition 事件验证输入法组合路径；未逐版本人工测试第三方中文 IME 候选窗行为。
- 代码块、表格、图片在编辑态保持 Markdown 文本/行内显示，完整视觉由阅读模式呈现；符合 v0.3 设计边界。
