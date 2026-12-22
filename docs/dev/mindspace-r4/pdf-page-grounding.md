# PDF 页码与定位（R4）

## 1. 页码身份

- PDF 页码来自 `lopdf::Document::get_pages()` 的页序号（1-based），逐页调用 `extract_text_with_limit`；每个 chunk 固定携带 `page_number` 与 locator `{"kind":"pdf_page","page":N,...}`。
- 不在页间拼接文本：每页独立 chunk，跨页字符串不会伪装成同一页。
- 页文本被 chunk 切分时，同一页的多个 segment 保留同一 `page`，locator 带 `segment/char_start/char_end`；`source` 对应每个 chunk。
- 无实际页码的 DOCX/TXT/图片 chunk 的 `page_number = null`，不推断/编造页号。

## 2. 真实 PDF 验证（非自造文本样例）

`docs/dev/mindspace-r4/fixtures/manual-zh.pdf` 与 `manual-en.pdf` 由系统 `cupsfilter` 从文本生成，包含真实嵌入子集字体（PingFangSC/Monaco）与 ToUnicode CMap，共 2 页：

- `manual-zh.pdf`：第 1 页 “部署手册 第一页 部署窗口 ALPHA_R4_PDF 在 2026 年生效”；第 2 页 “回滚手册 第二页 回滚步骤 BETA_R4_PDF 与验证”。
- `manual-en.pdf`：第 1 页 `DEPLOY_TOKEN_EN_P1`；第 2 页 `ROLLBACK_TOKEN_EN_P2`。
- 真实文件 SHA-256 记录在 `fixtures/manifest.json`。

验证结果（`capabilities/leveler-mindspace/tests/r4_assets.rs::real_cupsfilter_pdf_fixtures_extract_normalized_chinese_pages`）：

- 中文 PDF 提取为 2 页 2 chunks；归一化后第 1 页包含 “部署手册 / 第一页 / ALPHA_R4_PDF”，第 2 页包含 “回滚手册 / BETA_R4_PDF”。
- 搜索 “部署窗口” 命中第 1 页；“回滚步骤” 命中第 2 页；搜索结果 `page_number` 与 `locator.page` 一致。
- 英文 PDF 同样按页定位正确。

## 3. 证据锚定链路

```text
Asset(ast_..., content_hash=原件 BLAKE3, storage_path=原件)
  └─ Source(src_..., kind=pdf_page, content_hash=原件 hash, artifact_ref=原件路径,
             locator={asset_id, chunk_id, page, quote, text_hash, ...})
       └─ Observation / Proposal.source_ids / Node.source_ids
```

- 搜索命中返回 `asset_id, chunk_id, page_number, source_id, locator, available`。
- Desktop 详情/搜索/证据跳转按 `page` 高亮对应 chunk，并展示来源与原件；无法定位时明确提示。
- 模型生成的提案只能经 Organizer 证据字段引用宿主提供的 `observation_id`，不能输出 page/asset_id/source_id；宿主绑定 locator，因此模型无法生成不存在的页码引用。
- 真实 Provider 验收中，模型回答“ALPHA_R4_PDF 出现在第 1 页”，与 fixture 第 1 页一致；同时给出真实 asset_id/page/source_id 引用（见 `evidence/real-provider-r4.log`、`evidence/desktop-real/r4-real-evidence.json`）。

## 4. 已知限制

- 复杂多栏、表格与矢量/旋转文字阅读顺序未建模；提取文本按 PDF 内容流顺序输出。
- 扫描/图片型 PDF 无文本层时返回 `text_unavailable`，不生成页码 chunk，也不生成伪造原文。
- 加密 PDF 当前拒绝并明确失败；不尝试破解或自动输入密码。
