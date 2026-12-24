# Markdown Renderer

## 结论

R1 Markdown 阅读已从简单标题/段落升级为正式 CommonMark/GFM 安全渲染器，使用现有 `marked` 18.0.14 lexer + 手写 DOM allowlist writer，不将不可信 Markdown 直接交给未经清理的 `innerHTML`。真实 Electron 验收中阅读模式覆盖标题、任务列表、代码高亮/复制、长表格滚动、图片/缺失占位/Lightbox、Wikilink/相对链接、TOC、文档查找、滚动恢复与安全链接拒绝。

## 实现

- **解析与安全**：`marked.lexer` 仅产生 token；`markdown.mjs` 递归创建 DOM 节点。链接允许 http/https/mailto 等安全目标；外链生成 `<a target="_blank" rel="noopener noreferrer">`；`javascript:`/`vbscript:`/`file:`/危险 data 等被拒绝为不可点击文本。原始 HTML 以字面文本显示，不进入 `innerHTML`。
- **标题与锚点**：H1–H6 生成唯一 DOM id + 锚钮；H1 由阅读标题承担，正文解析避免重复主标题（frontmatter 与 H1 由投影拆出）；支持 TOC H2–H4 列表并滚动到目标。
- **GFM**：任务列表复选框 `disabled` 并带 aria-label；删除线、嵌套列表、引用、行内代码；表格包入 `.markdown-table.md-table-scroll`，`tabindex=0`、role region，内部横向滚动，页面不横向溢出。
- **代码**：`highlight.js` 11.11.1 common 构建离线打包到 vendor；严格 class 白名单写入高亮 span（仅 `hljs-*`/`language[-_]`）；每代码块含语言标签与复制按钮；复制优先 `window.desktop.copyText`（主进程 IPC `desktop:mindspace-copy-text`），回退 navigator clipboard / 临时选区。
- **图片**：本地受控 asset 通过 Runtime `read_mind_space_asset` 加载为 data URL，figure + caption；缺失图片显示可见占位而非静默消失；点击打开 Lightbox，Esc 关闭。
- **链接**：标题锚点按钮滚动；外部安全链接新窗口；相对 `.md` 链接经 `onOpenNote` 在 MindSpace 打开并保持阅读模式；附件链接走 `onOpenAsset`；Wikilink 解析存在性并标记缺失，缺失点击不创建笔记；知识链接不走出当前 Space。
- **阅读工具**：文档内查找（TreeWalker + CSS Custom Highlight `ms-find`/`ms-find-current`），显示计数、上/下跳转、Esc 关闭；阅读滚动位置按标签恢复。

## 验证

真实 Electron 通过（`evidence/main-validation/real-electron/acceptance.json`）：

| Check | 观察 |
| --- | --- |
| `markdown_gfm_rendering_code_tables_tasks_images_links_and_safety` | h2/h3/h4 与 2 任务复选框禁用、2 代码块、10 高亮 span、2 复制按钮、表格可滚动且页面无横向溢出、图片 data URL、alt 正确 |
| `code_copy_copies_exact_source` | 剪贴板等于原始 JS 代码（含换行） |
| `image_lightbox_opens_and_esc_returns` | 打开与 Esc 返回 |
| `toc_lists_h2_h4_and_navigates` | TOC 含 二级/三级/四级标题 |
| `document_find_highlights_matches_and_escape_closes` | `1/1` 与 highlight 生效，Esc 关闭 |
| `reading_scroll_position_restores_across_tab_switch` | `scrollBefore=640` → `scrollAfter=640` |
| `relative_link_from_reading_opens_target_and_keeps_reading_mode` | 目标以 `read` 模式打开 |
| `missing_wikilink_is_marked_and_click_does_not_create_note` | 缺失态可见，点击不创笔记 |
| `invalid_yaml_reading_shows_warning_and_raw_readonly_without_rendering_yaml` | 非法 YAML 只读原文 + 警告，不冒充渲染 |
| `no_renderer_errors` | `[]` |

单元测试：`products/codeleveler/desktop/test/markdown.test.mjs` 13 项；Desktop 总回归 462 PASS。

## 明确未实现

数学公式、Mermaid、脚注、原始 HTML 渲染与插件体系不在本轮范围，保持文本/安全显示而不冒充支持。
