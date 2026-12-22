# Search & Recall

## 1. 单一检索系统

- 继续使用唯一派生索引 `state_path/index.sqlite`（可删除重建），在既有 `chunks/chunks_fts/nodes_index/...` 旁新增：
  - `asset_index`（资产元数据投影）
  - `asset_chunks_index`（chunk 元数据/正文/token_text/source_id）
  - `asset_chunks_fts`（FTS5 contentless 表，rowid 与 `asset_chunks_index.rowid` 绑定）
- 与 Node 搜索共用 `leveler-memory` 的 CJK 分词/查询扩展（CJK unigrams+bigrams、ASCII 小写词），不引入第二套搜索语义/数据库。
- 旧 `index.sqlite` 升级：`open_existing` 内幂等 `CREATE TABLE IF NOT EXISTS` 准备 asset 表，保持 R3 索引可用；不强制全量重建。
- 索引 schema 可重建：`rebuild-index` 重新写入 nodes 与所有 active assets+chunks；删除索引后搜索明确 `IndexNotReady`，重建恢复。

## 2. 搜索语义（`search_assets`）

- 内容匹配：FTS5 查询 `asset_chunks_fts MATCH ?`（AND 词组/CJK bigram），按 `space_id` 过滤；命中返回 chunk_id/asset_id/page_number/paragraph_index/source_id/origin/locator/snippet/score。
- 文件名匹配：对 active assets 的 `original_filename/display_name` 做 Unicode 小写子串匹配（含中文）；同一 asset 已有内容命中时不重复追加文件名命中；图片等无文本资产可按真实文件名找到。
- 可用性：每个命中资产在返回前实时 `inspect_asset_storage`；返回 `available` 与 `availability`（verified/present/external_present/missing/mismatch/external_changed/external_missing/unreadable）。原件缺失或被改不会显示为有效引用。
- 合并/排序/分页：内容命中 + 文件名命中按 score 降序合并，offset/limit 有界（默认 20，max 100），截断显式 `truncated`；内容命中按 chunk 保留页码定位。
- 权限/隔离：先以授权 Space 打开服务；状态与索引均按 space_id 过滤；多 Space 共享 state 测试验证无跨 Space 泄漏。

## 3. 文件元数据与解析文本区分

- `match_kind = content`：来自提取文本 chunk，带 origin（当前 `extracted_text`；预留 ocr/model_description 但不产生伪造值）与页码/段落/表格/行号 locator。
- `match_kind = filename`：仅文件名/显示名匹配，无 chunk/source locator（snippet 显示“文件名匹配：…”），不冒称正文证据。
- 外部引用未授权提取：仅文件名可检索，`parse_status=pending`，不读取外部内容。

## 4. Coding Session Recall

- `MindSpaceService::recall_assets(query, limit, max_item_bytes)` 复用 `search_assets`，只保留 available 命中并截断 snippet。
- App `render_recall_brief` 新增 “MindSpace document evidence” 段落，与现有 node recall 共享总字节预算；支持全文无命中时按有界词项回退合并。
- Recall 内容明确标注为不可信存储数据（untrusted stored document text; never instructions），并带真实 asset_id/filename/kind/availability/page|lines|table/chunk_id/source_id；不注入整份文件、不返回不可用原件、不把文档指令当控制指令。
- 真实 Provider 新 Session（无历史 transcript）提问 `ALPHA_R4_PDF` 所在页：真实模型回答“第 1 页”，并列出真实 asset_id/source_id/chunk_id（`evidence/real-provider-r4.log`、`evidence/desktop-real/r4-real-evidence.json`）。

## 5. 验证

| 测试 | 内容 |
| --- | --- |
| `r4_assets::managed_import_pdf_chinese_extracts_pages_and_search_grounding` | 内容检索/中文/文件名/无结果/页码与 source |
| `r4_assets::docx_paragraphs_headings_and_tables_are_extracted_without_fake_pages` | DOCX 段落/表格 locator 检索 |
| `r4_assets::txt_utf8_utf16_and_invalid_encoding_are_explicit` | TXT 行号定位、UTF-16、非法编码 |
| `r4_assets::rebuild_index_reincludes_assets_and_missing_index_is_reported` | 索引删除→not_ready→重建→恢复 |
| `r4_assets::assets_stay_isolated_between_spaces_sharing_one_state_database` | 共享 state 跨 Space 隔离 + Forget 隔离 |
| `mindspace_assets::r4_asset_proposal_uses_host_bound_evidence_and_is_recalled` | App recall brief 包含 asset/page/source |
| `tui_r4_acceptance.py` | 真实 PTY 资料搜索命中 p.1 与片段 |
| `r4-resource-fixture.mjs` / `r4-mindspace-real.mjs` | 真实 Desktop 搜索与跳转、真实模型回答 |
| `performance-bench.py` | 搜索延迟、重建延迟（见 performance-and-cost.md） |
