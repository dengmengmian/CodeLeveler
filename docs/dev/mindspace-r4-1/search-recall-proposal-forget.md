# Search / Recall / Organizer / Forget 接入（R4.1.7）

## 1. 单一索引与 Search

- 视觉完成写回直接复用 `asset_chunks`（`chunk_id`/`source_id` 由宿主确定性生成，`origin` 为 `ocr` 或 `model_description`，`page_number` 为真实 PDF 1-based 页码，`locator_json` 带 `visual_kind`、`visual_page`、`analysis_id`、`provider`、`model`、`prompt_version`、`result_schema_version`、`validation_status: model_derived`、`model_derived: true`、`input_sha256`、`quote`/`block_text` 等）。
- 同一事务 `apply_visual_analysis_rows` 写入 `sources`（`evidence_level=claimed`，`content_hash` 指向原件 BLAKE3，`verification_note` 说明“model-derived ... not manually verified”）及 `asset_sources`（`role=visual_chunk`），再通过既有 `index_asset_chunks` 更新 `index.sqlite` FTS。
- 不新增搜索库、独立向量库或第二真源。查询命中可定位到：
  - `asset_id` 与原件；
  - 真实 PDF 页码（`page_number`）；
  - 分析来源（`analysis_id`、Provider、Model、Prompt/Schema 版本、`run_index`）；
  - 派生地位（`model_derived` / `origin` / `evidence_level=claimed`）。
- OCR 文本、扫描 PDF 文本、视觉描述、元素标签/内容、解读均可检索；文本层 PDF 本地提取文本保留原 `origin=extracted_text` 并继续可检索。
- 同一图/页/kind 的重分析成功后替换该范围的派生 chunks/sources 与新索引记录，旧 Completed 分析行保留为 `superseded` 历史（不参与当前搜索）；不产生重复文本命中。
- 索引失败时分析行 `index_state` 记录非 indexed，启动/重同步通过既有索引重建与 `resync_visual_asset_index` 修复；Forget 后的 Supersession/Suppression 指纹阻止重建复活。

## 2. Recall

- `products/codeleveler/leveler-app/src/mindspace/recall.rs` 在既有文献证据摘要中附带 chunk `origin` 与 `model_derived` 标记（Provider、Model、校验/非人工核验状态）。
- 搜索结果和 Recall 上下文把模型派生结果标注为“模型生成（OCR/描述），非人工核验”，并保留页码/来源/Provider/Model 字段；不将其描述为原件原文或 `verified`。
- 普通问答只读取既有 chunks/检索结果，不触发新的视觉 OCR 任务；视觉任务只由显式的视觉分析/理解命令创建。
- 用户问题（如“这张图里写了什么”）若走图片附件路径，沿用既有图片输入链路；MindSpace 资料问答不自动外发未授权的资料图片。

## 3. Organizer / Proposal / Commit Authority

- `mindspace/organizer.rs` 的 `prompt_observations` 为每个证据块附带 `chunk_origin` 与 `model_derived`，使组织器提示和 proposer 观察能够区分模型派生内容。
- `mindspace/asset.rs` 资产文献观察与提案路径保留 `model_derived` / `chunk_origin`，并新增 `MindSpaceAssetProposal` 调用类别（账本独立归属，不冒充 `MemoryDream`）。
- 视觉结果进入既有 Proposal 流程；自动提交资格继续由既有 `auto_commit_low_auto`、风险分级与 Commit Authority 决定，不因内容来自视觉模型而放宽，也不新增自动审批。
- 测试 `visual_derived_chunks_feed_asset_proposal_with_lineage` 验证 R4.1 视觉结果可作为证据进入提案请求，且 payload 带 `model_derived=true` 与 `chunk_origin="ocr"`。
- 仍需注意：Proposal 仍不能直接越过 Commit Authority 写知识节点；是否合并进入 Node 由既有提案/审批/提交路径决定。用户手动修正结果复用了既有笔记/Revision 编辑与提案路径（见 `product-surfaces.md`）。

## 4. Forget / 重建 / 外部引用

- 既有 `forget_asset_derived` 在事务中额外 `DELETE FROM asset_visual_analyses`（该资产所有分析行/用量/状态），同时删除既有派生 chunks、sources、asset_sources、索引记录并写入文本抑制指纹与 tombstone。
- 删除视觉分析行/派生 chunks 后，重建索引不会复活其文本：重建时 tombstone/suppression 仍生效。
- 外部引用（`storage_kind=external_reference`）Forget 仅清理本地派生数据/视觉结果/索引，不删除外部原件文件。
- 进行中任务遇到资产被 Forget 或原件变化：worker 在写回事务重新校验资产 active 与 `content_hash`，失败返回 `VISUAL_ASSET_STALE`/`VISUAL_ASSET_UNAVAILABLE`，不写入幽灵结果。
- Forget 同时覆盖分析状态（pending/running/unknown 等行被删除），不会在之后重新出现在资料列表或恢复队列。
