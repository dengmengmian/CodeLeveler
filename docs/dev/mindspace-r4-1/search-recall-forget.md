# Search / Recall / Organizer / Forget

## Search

- 视觉结果只写既有 `asset_chunks` / `sources` / `asset_sources` 与同一 `index.sqlite` FTS；不新建搜索库或向量库。
- 结果带 `asset_id`、真实 `page_number`、`source_id`、`chunk_id`、`origin`（`ocr` / `model_description` / `extracted_text`）、`model_derived` locator 与 Provider/Model/Prompt/Schema/input hash。
- 真实混合 PDF 评测（`evidence/visual-eval/raw/searches.json`）：
  - `MIXED_TEXT_PAGE_ONE` → `page_number=1`, `origin=extracted_text`（本地文本层）；
  - `MIXED_SCAN_PAGE_TWO` → `page_number=2`, `origin=ocr`, locator 含 `model_derived:true`、analysis_id；
  - `ALPHA_R41_ZH` → 图片 OCR 命中，来源为 `ocr` 模型派生。
- 扫描 PDF 两页在真实评测与 SIGKILL 测试中均按 host page 1/2 可检索；重复/重试不产生重复命中（chunks=2/dedup 测试）。
- 搜索过滤支持既有 Space 隔离；跨 Space 不可见且测试覆盖既有 R4 隔离与 R4.1 测试。

## Recall

- `mindspace/recall.rs` 的文献证据摘要标注 chunk `origin` 与 `model_derived` / Provider / Model / “非人工核验”语义，避免把模型输出当原文。
- 普通问答/Recall 只读取既有 chunks/索引，不自动触发新的全量视觉 OCR；只有显式视觉命令才创建 Provider 请求。
- 已有真实 Desktop 回归脚本（R4）覆盖 Recall 引用资源来源页；R4.1 未改变原有文本层 Recall 路径，文本 PDF/资料回答回归通过。

## Organizer / Proposal

- `mindspace/organizer.rs` 的提示观察带有 `chunk_origin` 和 `model_derived`；`mindspace/asset.rs` 文献观察与提案 payload 保留这些字段；账本新增 `MindSpaceAssetProposal` 类别不混入旧 Dream。
- 视觉结果可进入既有 Organizer Proposal，但不绕过 Proposal/Commit Authority；自动提交资格继续由既有规则决定，不因视觉派生放宽。
- 测试 `visual_ocr_chunks_enter_organizer_proposals_with_model_derived_lineage` 已验证视觉 OCR 证据进入提案请求并带 `model_derived=true`、`chunk_origin=ocr`；R4 既有 Organizer 拒绝模型提供 Asset/Source 身份字段测试继续通过。

## Forget

- `forget_asset_derived` 在事务中删除该资产 `asset_visual_analyses`、派生 chunks、sources、asset_sources、索引记录并写入 tombstone/suppression；重建索引不复活。
- 真实 Runtime 在途 Forget 测试（`mindspace_visual_runtime_kill`）：运行中任务收到 Forget 后，延迟 4s 的 Provider 响应返回也未产生分析行或索引命中，其他资产结果不受影响。
- 外部引用资产 Forget 只清本地派生/视觉数据，不删除外部原件（既有 R4 测试 + `visual_requires_authorized_external_asset_and_active_asset`）。
- 真实 E2E 未执行 Forget UI 后重建，但既有 R4/RC 测试与上述在途测试覆盖同一数据库/索引路径。
