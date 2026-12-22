# Import & Storage Consistency

## 1. 为什么需要 Intent Journal

Vault 文件系统与 `state.sqlite` 无法共享事务。R4 复用 MindSpace 既有 `ScopeLease` + 持久 Intent 思路，新增 `asset_imports` 生命周期作为文件/数据库之间的可恢复日志：

```text
staging ──copy+hash+verify──▶ staged ──atomic publish──▶ published ──parse+derived commit──▶ completed
   │                           │                            │                               │
   └─ interrupted before      └─ hash mismatch/           └─ unverifiable recovery        └─ index failed → index_pending
      verification: failed       missing bytes: failed      window: failed, never fake
```

- `staging`：已登记意图，临时文件可能不完整；**绝不**信任/发布 staging 临时字节。
- `staged`：临时文件完成流式拷贝，已回读重算 BLAKE3 与大小并写入 `observed_hash/size_bytes`。
- `published`：临时文件通过 hard-link no-clobber 原子发布到 `destination_path`，asset 行已登记，进入解析。
- `completed`：解析结果已提交 + 索引同步（或解析明确为 `metadata_only/text_unavailable/failed/partial`，真实状态保存在 asset）。
- `index_pending`：解析已提交但索引同步失败；`index_state=failed` + index health dirty，不伪造 indexed；reconcile/recovery/retry 可修复。
- `deduplicated`/`referenced`：去重或外部引用终态。
- `failed`：带真实原因，不创建虚假 asset。

## 2. 托管导入步骤（`import_managed_asset`）

1. 源预检：UTF-8 文件名校验、`symlink_metadata` 拒绝 symlink/非普通文件、大小 ≤ 64 MiB、读取 64 KiB 前缀按 magic/声明扩展识别格式；不支持或 magic 不符在复制前拒绝。
2. 生成 `asset_id/import_id/operation_id`，插入 `staging` intent。
3. 流式拷贝 64 KiB 块到 `.mindspace/tmp/<space>/<import>.part`，边写边算 BLAKE3；写入超限立即失败并删除临时文件；`sync_all`。
4. **回读临时文件**重新 hash 与大小，必须与流式计算一致，否则失败。
5. 检查遗忘抑制：`is_fingerprint_suppressed(space, "asset_hash", hash)` → `Forbidden` 并删除临时文件（已遗忘内容不能靠重复导入复活）。
6. 同 Space 内容去重：`find_active_asset_by_hash` + 验证现有原件仍可用 → 返回现有 Asset（`deduplicated=true`），保留原文件名与原件，不覆盖；若现有原件缺失/损坏则拒绝并提示先 verify/forget。
7. 获取 Space `scope_lease`；确保目标父目录安全创建；目标已存在时校验字节，存在不同字节拒绝；不存在时 `hard_link(temp, dest)` 原子 no-clobber 发布并 `sync_parent_dir`；删除临时文件。
8. 登记 `assets` 行（`storage_state=present`，`parse_status=pending`），更新 intent 为 `published`，释放 lease。
9. 解析阶段：重新读取 Vault 原件并验证 hash/size（不信任发布后磁盘），解析 → 生成 chunks/sources/links → `apply_asset_parse_result` 单事务替换派生数据并更新 asset parse 元数据 → 同步 `index.sqlite`；索引缺失时调用完整 `rebuild_index`（会包含 assets）。
10. 写 import 终态与审计 `asset_parsed/asset_parse_failed/asset_imported`；`AssetImportOutcome` 返回真实 `index_synced/chunk_count/warnings`。

原件字节 Hash 一致性：源→临时→回读→发布→解析前读取每一步校验；`document_parse` 之前以 Vault 实际字节重新计算 hash。

## 3. 崩溃窗口与恢复（`recover_asset_imports`）

在每个 `reconcile()`（含 watcher 触发）运行；`recover_asset_imports` 也可直接调用：

| 崩溃/失败窗口 | 恢复行为 | 测试 |
| --- | --- | --- |
| `staging` 拷贝中断 | 删除临时文件；标记 import failed（"interrupted during copy before hash verification"）；无 asset；绝不发布部分字节 | `crash_windows_recover_only_verified_bytes_and_report_unverifiable_state` 场景 2 |
| `staged` 临时文件完整 | 重新 hash 必须等于 `observed_hash`；不匹配删除并 failed；匹配则发布、登记、解析、索引 | 场景 1 |
| 发布后（已 link 到目标）数据库未登记 | 目标 hash 与 `observed_hash` 匹配 → 登记 asset 并解析；不匹配保持原文件不动、failed | 场景 3 / 4 |
| asset 已登记、解析前崩溃 | 保持 parse pending；恢复重新验证原件并解析/index | 场景 5 |
| 解析后索引未完成 | 只重试索引同步；失败保持 `index_pending`，记录 index health dirty；不伪造完成 | `rebuild_index`/恢复逻辑 + index tests |
| 重复导入请求 | 去重路径（同 hash 复用；不同字节同名新建 asset 独立目录） | `dedup_keeps_original_name_and_new_bytes_with_same_name_stay_separate` |
| 删除过程崩溃（Forget） | tombstone 先持久化 `pending`；reconcile/recover_pending_tombstones 继续校验 hash 删除原件、清索引/派生、更新 completed/quarantined | `forget_asset_is_tombstone_first_removes_index_and_refuses_reimport` 等 |
| 外部引用目标修改/删除 | 每次 inspect/verify/extract 实时校验；`external_changed`/`external_missing`；提取拒绝、搜索/预览标 unavailable | `external_reference_registration_extraction_change_and_forget_boundaries` |
| 用户移动/重命名托管原件 | reconcile 在 Vault 内有界扫描（≤50k 项、只匹配缺失资产大小），唯一内容 hash 匹配 → 更新 `storage_path`、Source `artifact_ref`、审计 `asset_relocated`；Asset/Source ID 不变；无法唯一证明则保持明确 missing | `moved_managed_original_is_relocated_by_hash_with_stable_asset_and_source_identity`；真实 Obsidian 移动验收 |
| 索引删除/损坏 | 搜索显式 `IndexNotReady`；`rebuild-index` 从 state+Vault 重建（含 assets）；assets 搜索恢复 | `rebuild_index_reincludes_assets_and_missing_index_is_reported` |
| 解析任务取消 | 当前无显式取消命令；中断由 staging 崩溃恢复覆盖并显式披露 | acceptance-matrix |

恢复产物遵循 `AssetRecoveryReport { examined, completed, failed }`，失败项写回 import state/error；reconcile 把失败加入 `warnings`。所有恢复操作不跨 Space。

## 4. 审计

- `asset_import_deduplicated`、`asset_parsed`、`asset_parse_failed`、`asset_reference_registered`、`asset_relocated`、`forget_requested`、`forget_completed/quarantined`。
- 审计 detail 只含 ID/文件名/哈希/计数/状态，不写入提取正文或原始文件内容。
