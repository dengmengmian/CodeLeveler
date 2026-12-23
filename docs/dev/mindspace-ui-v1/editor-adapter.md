# Owned Editor Adapter（CodeMirror 6）

## 契约

`src/mindspace/editor-adapter.mjs` 导出 `createMarkdownEditorAdapter({onDocChange,onSelectionChange})`。业务视图（`note-view.mjs`/`workspace.mjs`）只使用以下方法，不直接接触 `EditorView`/`EditorState`/`Transaction`：

| 方法 | 说明 |
| --- | --- |
| `mount(host,{doc,selection,readOnly,theme})` | 在 host 挂载 CodeMirror 6，恢复 selection（越界 clamp），设置只读/主题 |
| `unmount()` | 销毁视图并返回 `{doc, selection:{anchor,head}}`，用于草稿与光标保存 |
| `destroy()` | 等价 unmount 生命周期清理 |
| `getDocument()` / `setDocument(doc,{selection})` | 读取/替换文档并标记初始值 |
| `focus()` | 聚焦编辑区 |
| `setSelection(selection)` / `getSelection()` | 锚点/头偏移读写（clamped，返回 from/to） |
| `insertText(text)` / `replaceRange(from,to,text)` | 受控替换并滚动可见、更新光标 |
| `setReadOnly(flag)` | 通过 Compartment 动态切换只读与 contenteditable |
| `setTheme(theme)` | 通过 Compartment 切换 `data-editor-theme` |
| `getDirtyState()` | 文档与初始文档比较 |
| `wrapSelection(prefix,suffix)` / `prefixLine(prefix)` | 格式栏：加粗、行内代码、标题、Wikilink 插入 |
| `revealOffset(offset)` | 将偏移滚入视野（来源定位辅助） |

## 内部扩展

- `history`, `drawSelection`, `dropCursor`, `bracketMatching`, `highlightActiveLine`, `highlightSelectionMatches`, `search`，`markdown({base:markdownLanguage})` + `syntaxHighlighting`，`lineWrapping`。
- 键位：`markdownKeymap`、`defaultKeymap`、`historyKeymap`、`searchKeymap`、`indentWithTab`。
- `EditorState.lineSeparator.of('\n')` 固定 LF；`tabSize=2`；contenteditable `aria-label="Markdown 编辑器"`、`spellcheck=false`、autocapitalize/autocomplete off。
- 主题/只读使用独立 Compartment 可动态重配；高亮样式使用现有 Graphite CSS 变量（not hardcoded palette）。

## 构建与依赖边界

- `scripts/codemirror6-entry.mjs` 只导出 adapter 需要的符号，`scripts/build-vendor.mjs` 用本地 esbuild 打成一个 ESM `src/vendor/codemirror6.mjs`（约 1.0MB），顶部带 MIT 版权 banner；lint 显式忽略生成产物。
- 固定版本（MIT）：`@codemirror/state 6.7.6`、`view 6.44.4`、`commands 6.11.2`、`language 6.13.1`、`search 6.7.3`、`lang-markdown 6.5.3`、`@lezer/highlight 1.2.5` 及锁文件解析的 Lezer/辅助包；完整清单、版本与许可证文本见 `products/codeleveler/desktop/THIRD_PARTY_NOTICES.md`。
- 不加载 CDN，不需要网络；不复制 Obsidian 源码。

## 验证

真实 Electron 验收检查 `codemirror6_editor_mounted`（contenteditable/aria/CM DOM）、dirty 状态、切 Tab 保留草稿、保存/冲突/恢复、主题切换和重启恢复；`npm test` 的 store 辅助纯函数测试独立验证持久化/ Graph 等非 DOM 逻辑（434 passed）。

## 测试输入说明

Playwright Electron 验收采用真实键盘 Enter 与单行 `insertText` 组合。曾观察到 CDP `Input.insertText` 一次注入多行中文文本时，Chromium/CodeMirror 在虚拟滚动临界视口下丢失换行的输入层行为；逐次 Enter + 单行插入的稳定路径与真实键盘一致，验收脚本已改用该路径并新增 frontmatter 有效性断言。
