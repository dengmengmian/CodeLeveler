# Privacy, Secrets & Forget

## 1. 敏感数据边界

- 导入/解析默认在本地完成；原始 bytes/完整文本不会默认上传外部 Provider。
- 仅当用户显式点击“生成知识提案”/调用 `ProposeMindSpaceAsset` 时，宿主才把有界精选片段（≤8 chunks，每段 ≤8 KiB）作为不可信 Observation 送入 Organizer；模型配置默认（DeepSeek）无视觉能力，不上传原始文件字节。
- 送入模型前对选中片段执行 `ensure_no_secret`；命中凭据样式时拒绝调用模型并返回明确错误（测试证明无请求发生）。日志/审计只写 ID/哈希/计数/错误摘要，不记录原始正文。
- 原件与派生知识遵守同一 Space 访问策略/所有权边界（复用 `open_service_for_space`），跨 Space 不可见；多 Space 共享 state 测试覆盖列表/搜索/预览/Forget 隔离。
- 用户导入含凭据文档本身不被阻止，但不会自动发送模型；原件受 Vault 文件权限保护；R4 不宣称对 Vault 中明文敏感文件做加密存储（不在本轮范围）。

## 2. Forget 语义区分

| 操作 | 行为 | 不做什么 |
| --- | --- | --- |
| Forget Node（既有） | tombstone + 文件/修订/blob/关系/索引清理，原失败抑制 | 不删除该 Node 曾引用的 Asset 原件（共享保护测试 PASS） |
| Forget Source（既有扩展） | 删除 Source 并移除节点引用；若属于 Asset chunk，额外删除该派生 chunk 与索引、抑制其文本指纹 | 不删除 Asset 原件/其他 chunks；Asset 仍 active |
| Forget Asset（R4 `forget_asset` / `ForgetMindSpaceAsset`） | 先写 pending tombstone（目标 asset/hash/remove_original/storage_kind/source_ids）；同一事务写抑制指纹（`asset_hash`、`asset_id`、`asset_path`、chunk 文本归一化指纹）+ 删除 chunks/asset_sources + Source 状态转 `forgotten` 并 scrub locator/artifact_ref/verification_note；提交后按 hash 复核删除托管原件（异常 quarantine）、移除 asset 索引、从 Node 移除 source refs、更新 tombstone completed/quarantined；审计 | 不删除 Node（仍保留内容，仅移除引用）；不删除 external 外部文件；删除原件前若字节变化则 quarantine 保留文件并明确报告 |
| Forget 外部引用 | 同 Asset Forget 派生清理；始终不触碰外部文件 | 不删除外部原件；明确 `original_removed=false` |
| 删除托管原件（remove_original=true） | 校验当前文件 hash==tombstone hash 后才 unlink；失败/不一致 quarantine | 不盲目按路径删除未知字节 |
| `remove_original=false`（CLI `--keep-original`） | 清理派生/索引/来源，保留托管原件文件并报告 | 不假装原件已删除 |

## 3. 防复活与共享保护

- Forget Asset 写入 `asset_hash` 抑制；后续托管导入、外部引用登记、恢复注册遇到相同 hash 均 `Forbidden`（测试覆盖托管/外部/恢复路径）；chunk 文本指纹写入 `normalized_text`，Capture/Dream/Organizer 的既有 suppression 检查可阻止被遗忘文本通过对话重新变成知识。
- Forget 只影响当前 Space；共享 state 的其他 Space 同内容资产不受影响（隔离测试）。
- Forget 节点测试验证共享 Asset 原件 hash 不变、仍 active、搜索结果仍 available；只有显式 Forget Asset 才删除原件。
- 崩溃恢复：`recover_pending_tombstones`（既有）扩展 `target_kind="asset"`，在 reconcile 继续完成待删除原件/索引/source 引用清理；quarantine 记录保留。

## 4. 验证

- `forget_asset_is_tombstone_first_removes_index_and_refuses_reimport`：tombstone/原件删除/索引清空/source scrub/node source 清理/re-import refused。
- `forgetting_a_citing_node_never_deletes_the_shared_asset_original`：共享原件保护。
- `forgetting_one_chunk_source_removes_only_that_derived_chunk`：Source Forget 边界。
- `external_reference_registration_extraction_change_and_forget_boundaries`：外部文件不删除 + 修改检测 + 遗忘后恢复同字节仍拒绝。
- `assets_stay_isolated_between_spaces_sharing_one_state_database`：跨 Space 隔离。
- `r4_asset_proposal_refuses_credential_like_document_evidence`：敏感片段不发送模型。
- 真实 Desktop `r4-resource-fixture.mjs`：UI 遗忘后资产列表消失、`notes-zh.txt` 原件从磁盘删除；真实 Obsidian 验收：reconcile 不修改 `.obsidian` 配置。

## 5. 已知边界

- FullAccess Shell 保持既有行为，未新增 Vault Shell 写隔离（用户既有决策，不作为 R4 阻塞）。
- 外部引用文件不会被 MindSpace 删除或备份；其后续变化由用户系统负责，MindSpace 只报告状态。
- Vault 原件本身为明文普通文件（Obsidian 可读）；依赖 OS 文件权限与 Space policy，不在 R4 增加加密容器。
