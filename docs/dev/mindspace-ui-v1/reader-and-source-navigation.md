# 内置阅读器与来源导航

## 总览

`reader-view.mjs` 统一渲染 `asset` Tab，按 `asset_kind` 展示真实原件与派生数据；所有来源跳转落到 `asset` Tab 的对应 `asset_id` 与 locator，不要求用户回总览页。原件不可用/被遗忘/权限撤回/损坏均显示明确错误态。

## PDF（真实渲染）

- `pdf-reader.mjs` 使用本地 `pdfjs-dist 6.5.438`（Apache-2.0），import `../../node_modules/pdfjs-dist/build/pdf.mjs`；worker `pdf.worker.mjs`、`cmaps/`、`standard_fonts/`、`wasm/`、`iccs/` 全部通过 `leveler-desktop://desktop/node_modules/pdfjs-dist/...` 协议从本地 node_modules 提供（路径前缀 containment 校验），无 CDN/网络。
- 页面渲染到真实 `<canvas>`，按 `devicePixelRatio` 缩放；支持页码显示、上一页/下一页、指定页码跳转、缩放 +/- 与适应宽度；解析/渲染失败显示错误与重试，不显示假页。
- 左侧/下方 OCR/Vision 面板可对照原始 PDF 页面与 `model_derived` 结果；支持选择页码/范围发起视觉分析（需明确同意）并在完成后以模型标签呈现文本/描述/元素/不确定性，不把模型结果冒充原文。
- 销毁时 `pdf.cleanup()` + `loadingTask.destroy()` 清理资源（兼容 v6 无 `document.destroy`）。
- 验收：`real_pdf_canvas_rendered`、`pdf_original_extracted_comparison`、`pdf_zoom`、`pdf_page_jump_and_next`、`corrupt_pdf_error_state`。

## 图片

- 显示真实 base64 原件（`read_mind_space_asset` original，上限 8MB），支持适应/缩放/拖动（`imageZoom/imageX/imageY`）；显示 MIME/大小/hash/原件可用性；无原件显示不可用原因。
- OCR/Vision 区：空态提示申请分析（可填写问题/模型），同意后发起 `request_mind_space_visual_analysis` / `consent_mind_space_visual_analysis`；结果标 `model_derived`，展示提取文本、描述、元素、不确定性；支持取消/重试。
- 验收：`image_reader_original_preview`、`image_reader_ocr_empty_state`、`visual_consent_dialog`、`ocr_result_model_derived`、截图 `v1-image-ocr-light-1280.png`、`v1-ocr-consent-1280.png`。

## DOCX / TXT

- DOCX：读取 R4 提取结果块（`docx_heading`/`docx_paragraph`/`docx_table_row` 按顺序渲染标题/段落/表格行），明确标“提取内容视图”，不伪称原始分页；支持搜索/定位。
- TXT：真实文本带行号、搜索词高亮与计数；显示字符/行数信息，不截断校验状态。
- 验收：`docx_extracted_content_view`、`txt_line_numbers`、`txt_search_highlight`。

## 来源证据与双向跳转

- 笔记 Inspector「来源」tab 列出节点 `sources`，显示 `evidence_level/status`、locator 人类可读位置（第 N 页/段落/块），提供打开原件。
- 笔记工具栏「对照原始资料」在有 primary source 时直接打开对应 `asset` Tab 并定位 `page_number/paragraph_index/chunk_id`（`applyFocus`）；无来源时明确说明。
- 图片/PDF/TXT 内的关联知识/提案证据链接可返回笔记（`openNote`）；图谱来源节点打开对应资料；审核详情证据“打开原件”同样进入阅读器；浏览器式历史（`⌥←/→`）可返回原笔记。
- 验收：`toolbar_source_compare_available`、`source_deep_link_opens_pdf`、`graph_source_node_opens_real_asset`、`v1-committed-note-source-1280.png`、`v1-pdf-reader-light-1280.png`。
- 原件缺失/被遗忘/不可用：`asset.available=false`、`availability` 原因在头部 badge 与状态卡显示；不伪造缓存原文。

## 安全

- 原件请求通过 Runtime 协议读取，主进程协议仅本地静态服务；PDF MIME/内容由 PDF.js 解析，无 JS 执行；渲染容器使用 DOM textContent 与 allowlist Markdown，不注入模型 HTML。
- 视觉分析必须用户同意（`visual_consent_dialog`）；显示 `model_derived` 标记；未支持视觉/模型错误作为明确错误显示，不静默丢原件。
