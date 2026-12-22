# Source Lineage & Grounding

## 1. 证据等级与边界

- 原件字节：导入/恢复/预览/验证时以 BLAKE3 校验，`storage_state=present|external_present` 且有实证才标 available/verified；原件缺失/改动/外部变化明确不可用。
- 提取文本：由本地解析器从验证过的原件字节提取，记录 parser/version、`text_hash`、页码/段落/表格/行号；Source `evidence_level = observed`，verification_note 说明来源与解析器。
- 模型知识：Organizer Proposal `origin.actor = organizer`，Node `trust = claimed`；模型生成的摘要/推断不提升为 `verified`，不修改原件。
- 用户确认：审批/提交行为产生独立 Decision/Commit 记录；`applied` 仅由 Commit Authority 写入成功返回。

## 2. 宿主绑定引用（模型不能自造）

- Asset/Chunk/Source/Page 全部由宿主依据真实解析结果生成，Observation 的 `statement/body/source_id/origin` 由宿主构造（asset_evidence origin 携带 asset_id/chunk_id/source_id/page/paragraph/operation_id）。
- Organizer 模型只返回 `decision/evidence` 等 schema 字段；`evidence` 必须解析到宿主提供的 `observation_id` 或 relative_path（不存在的证据被拒绝）。
- 模型若试图在 plan item 中提供 `asset_id/source_id/page` 等字段，`RawOrganizerItem::reject_extra_fields` schema gate 明确拒绝；应用测试 `r4_organizer_rejects_model_supplied_asset_or_source_identity_fields` 验证无 Proposal 创建、原 Source 未改变。
- Proposal 的 `source_ids/evidence_observation_ids` 来自宿主解析的证据集合；Node 的 `mkp_sources` 写入真实 Source ID。

## 3. Asset → Source → Observation → Proposal → Node

```text
Asset (原件 BLAKE3, ast_id)
  ├─ metadata Source (src_..., locator.asset_id, filename)
  └─ chunk Sources (src_..., locator={asset_id, chunk_id, page|paragraph|table|line, quote, text_hash})
       └─ Observation (obs_..., source_id, origin.asset_id/chunk_id/page, bounded body)
            └─ Organizer Proposal (source_ids, evidence_observation_ids, content_hash, risk, state)
                 └─ 用户批准 → Commit Authority → Vault Markdown + Revision + Node.source_ids + Index
```

- Asset → Source 关联同时保存在 `asset_sources`（space/asset/source/chunk/role）与 chunk `source_id`。
- 反查：`Source` → `find_asset_by_source` → Asset；Node/Proposal 的 source_ids → Source.locator → asset_id/page/chunk；Desktop 展示/跳转使用该链。
- 资产关联节点数通过 Node.source_ids 与 asset 的 source 集合交集计算；Forget 节点不删除共享原件；Forget 资产清理 source 引用并 scrub locator。

## 4. 长文档处理

- 解析有界（512 chunks、4M chars、2000 pages、64 MiB 文件），超限 `partial` + warning，不静默丢弃。
- 提案使用精选片段（最多 8 chunks），`focus` 先按查询词匹配片段否则取前 8；每段 body 限制 8 KiB；避免整份文档进入一次模型请求。
- 失败恢复：Observation ID 由 `(space, operation_id, asset, chunk)` 确定；Proposal operation id 同样确定；重试不会重复创建同一操作身份，提案仍走审批/抑制门禁。
- 模型请求前对选中片段执行 `ensure_no_secret`；检测到凭据样式内容时拒绝发送并报告错误（测试 `r4_asset_proposal_refuses_credential_like_document_evidence`，无模型请求发生）。

## 5. 验证证据

- 核心：`r4_assets::managed_import_pdf_chinese_extracts_pages_and_search_grounding`、`docx_...`、`forgetting_a_citing_node_...`、`forget_asset_...`、`moved_managed_original_...`。
- 应用：`mindspace_assets::r4_asset_proposal_uses_host_bound_evidence_and_is_recalled`（Proposal source_ids/locator/observation、commit、related nodes、recall）；injection 反例测试。
- 真实 Provider：`evidence/real-provider-r4.log` 中真实 Proposal 的 `source_ids`、Observation origin、PDF 第 1/2 页 locator 与提案页面级内容。
- Desktop：`evidence/desktop-r4-fixture/r4-fixture-proposal-lineage.png`、`evidence/desktop-real/r4-real-proposal-detail.png`。
