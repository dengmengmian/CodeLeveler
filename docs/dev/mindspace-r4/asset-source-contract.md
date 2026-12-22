# Asset / Source 契约（R4）

## 1. 对象与 ID

Nest 在既有 MKP V1 / MindSpace State 内，不引入第二套知识真源或第二数据库。

| 对象 | ID 前缀 | 生成 | 说明 |
| --- | --- | --- | --- |
| Asset | `ast_` | `ids::new_id`（CSPRNG ULID 风格） | 稳定资产身份；不来自文件名、路径或 hash |
| AssetImport | `imp_` | `ids::new_id` | 持久 Import Intent / Journal |
| AssetChunk | `chk_` | `deterministic_id("chk", "mkp-asset-chunk-v1", space+asset+index+text_hash)` | 幂等重解析的稳定派生片段 |
| Source（chunk） | `src_` | `deterministic_id("src", "mkp-asset-chunk-source-v1", space+asset+chunk_id)` | 与片段一一对应的来源 |
| Source（asset metadata） | `src_` | `deterministic_id("src", "mkp-asset-metadata-source-v1", space+asset)` | 文件级来源，图片/扫描 PDF 也可追溯 |

继承 MKP V1 对 Source/Node/Revision/Proposal 的全部校验（64 位小写 hex hash、ID 校验、空间归属）。

## 2. Asset 字段

`state.sqlite` 表 `assets`（schema_version = 1）记录：

- 身份/归属：`asset_id, space_id, owner_id, principal_id, import_id`
- 原件信息：`original_filename`（用户原始文件名，不翻译；仅作单一路径组件校验）、`display_name`、`mime_type`、`asset_kind`（`pdf|image|text|docx`）、`size_bytes`、`content_hash`（原件字节 BLAKE3）
- 存储：`storage_kind`（`managed|external`）、`storage_path`（managed 为 Vault 相对路径；external 为 NULL，外部路径仅在宿主 `source_locator_json` 中，不向模型投影）、`storage_state`（`present|missing|mismatch|unreadable|external_present|external_missing|external_changed`）
- 解析：`parse_status`（`pending|parsed|metadata_only|text_unavailable|partial|failed`）、`parser_name`、`parser_version`、`parse_error`、`metadata_json`、`index_state`（`pending|indexed|failed|removed`）
- 生命周期：`status`（`active|forgotten`）、`forgotten_at`、`created_at`、`updated_at`

校验规则：`asset.validate()` 与 `validate_original_filename()` 拒绝路径分隔符、隐藏/点路径、控制字符、跨平台不安全字符、保留设备名、超长名称；managed 路径必须是安全的 Vault 相对路径（不含点目录/逃逸）。

## 3. 存储布局

- 新建 Vault（英文系统目录）：`04-Resources/Assets/<asset_id>/<original_filename>`。
- Legacy 中文布局 Vault 沿用既有布局策略：`04-资料/Assets/<asset_id>/<original_filename>`（不强行新增英文系统目录，不破坏 R3 布局迁移）。
- 子目录 `Assets` 固定英文；原始文件名原样保留；同一文件名不同内容因 `asset_id` 目录隔离而不覆盖。
- 状态/解析/索引在独立 `state_path`（`state.sqlite`、`index.sqlite`），不放进 Vault 活动目录；附件文件不进入 SQLite 数据库文件。
- 临时文件位于 `.mindspace/tmp/<space_id>/<import_id>.part`（Vault 内同一文件系统，便于原子 no-clobber hard-link 发布；`.mindspace` 被 reconcile/watcher 忽略）。

## 4. 与 Source / Chunk / Node 关联

- 每个 Asset 至少 1 条 asset metadata Source；每个提取片段有 1 条 chunk Source。
- Source 使用既有 MKP `Source` 字段：
  - `kind`：PDF → `pdf_page`；图片 → `image`；TXT/DOCX → `document`
  - `content_hash`：原件字节 BLAKE3（与 Asset 一致）
  - `artifact_ref`：managed 原件 Vault 相对路径（移动重定位后更新）；external 为 NULL
  - `evidence_level = observed`，并带 parser/version 与“从已验证原件提取”的 verification_note
  - `locator`（JSON）包含：`asset_id, chunk_id, chunk_index, filename, kind, origin, text_hash, quote`；PDF `page`、DOCX `paragraph`/`table`/`row`、TXT `line_start`/`line_end`、chunk `segment/char_start/char_end`
- `asset_sources(space_id, asset_id, source_id, chunk_id, role)` 是 Asset ↔ Source 的显式关系；`asset_chunks` 保存片段正文与定位。
- Node 通过既有 `source_ids` 引用 Source；Proposal 证据通过 `source_ids`/`evidence_observation_ids` 关联真实片段，模型无法自造这些 ID。

## 5. 外部引用契约

- `AssetImportMode::ExternalReference` 只登记（校验存在、常规文件、符号链接拒绝、内容 hash、大小、格式），不复制 bytes，不删除外部文件。
- 默认 `parse_status = pending`、`extraction_authorized = false`；仅显式 `ExtractMindSpaceAsset`/`assets extract`/`授权提取内容` 后才读取外部文件生成可检索内容。
- 每次预览/提取/验证都重新校验外部文件 hash 与大小；变化/删除分别明确为 `external_changed`/`external_missing`，不伪造可用引用。
- Forget 外部引用只清理派生记录与索引，不触碰外部文件。

## 6. 权限与隔离

- 所有 R4 客户端命令沿用 `MindSpaceRuntime::open_service_for_space` 的 Space 绑定、access policy 与 principal 校验；未知 Space/读权限撤销 fail-closed。
- `assets`/`asset_chunks`/`asset_sources` 与 `asset_chunks_fts` 均按 `space_id` 过滤；共享 state 的多 Space 测试验证 list/search/preview/forget 互不泄漏。
- 原始路径、原始正文、解析内容不被模型直接访问；只有显式提案动作会把有界精选片段作为 Observation 交给 Organizer，且拒绝对含凭据样式的片段发往模型。
