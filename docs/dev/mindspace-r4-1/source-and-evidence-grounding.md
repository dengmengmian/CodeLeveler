# 来源、页码与证据链 Grounding

## 宿主拥有的身份

模型不产生也不接受任何持久身份或页号：

- schema `deny_unknown_fields`；`elements` kind 限定；
- `analysis_id` (`vsa_`)、`task_id` (`vst_`)、`chunk_id` (`chk_`)、`source_id` (`src_`)、page identity (`image` / `page:N`) 全部由宿主根据资产原件与 PDF 页序生成/校验；
- 模型返回伪造 `asset_id` 的响应被拒绝（`VISUAL_OUTPUT_SCHEMA_INVALID`），不写入任何 chunk/source；测试见 `visual_schema_retry_provider_failure_and_recovery_are_explicit` 与新增负控测试。

## 证据链

```text
space(sp_)
 └── asset(ast_, content_hash=BLAKE3 original bytes)
      ├── R4 text-layer chunks (origin=extracted_text, evidence_level=observed)
      └── visual analysis (vsa_, run_index, page_identity, provider/model, prompt/schema/options/question,
                           input_sha256/input_bytes/input_meta, validation_status=model_derived, usage)
           └── chunk (origin=ocr|model_description, page_number=真实 PDF 页或 null,
                      locator {analysis_id, visual_kind, visual_page, model_derived:true,
                               provider, model, prompt_version, result_schema_version,
                               validation_status, input_sha256, ...})
                └── source (evidence_level=claimed, content_hash=原件 BLAKE3,
                            verification_note="model-derived OCR/description ...; not manually verified")
                     └── asset_sources (role=visual_chunk)
                          └── 同一 index.sqlite FTS（page/asset/source/chunk 定位）
```

- 视觉派生内容永远不会覆盖原件字节或 R4 原始文本层 chunk；重分析成功以事务替换同 `(asset,page_identity,kind)` 的旧派生 chunk/source，旧分析行变为 `superseded` 保留历史与用量。
- 资产字节变化/授权失效/已 Forget 时，worker 写回事务重新校验 active + 原件 hash，不绑定错配资产（`VISUAL_ASSET_STALE` / `VISUAL_ASSET_UNAVAILABLE`）。
- 证据等级固定为 `claimed` + `model_derived`，不写 `verified`；Recall/Organizer/UI 都可见该标记。
- 真实证据落地：`evidence/visual-eval/raw/mixed.pdf.json` 搜索页 1 (`page_number=1`, `origin=extracted_text`) 与页 2 (`page_number=2`, `origin=ocr`, `model_derived` locator) 命中；`r41-real-evidence.json` 与 TUI 日志显示 `model_derived`、来源页和 source/chunk ID。
- 验证覆盖：`r41_visual.rs::visual_completion_builds_model_derived_lineage_search_and_forget`、`visual_ocr_chunks_enter_organizer_proposals_with_model_derived_lineage`、`mixed.pdf` 真实评测，以及新增 `mindspace_visual_runtime_kill` 中重试后 chunks=2（每页一条、无重复/错误页关联）。

## 人工确认与修正

视觉结果保持模型原始输出；用户通过桌面“以笔记确认/修正”创建/编辑独立笔记，不修改分析行、原件或原始文本层 chunk（真实 E2E 已断言 `detailAfterNote` 保留原模型输出，且原件 SHA-256 不变）。修正后的笔记仍经既有 `create_mind_space_note` / `update_mind_space_note` → `KnowledgeCommitAuthority` 保存，保留 Revision；过期 hash 触发冲突而非覆盖（见 `desktop-vision-ui.md`）。
