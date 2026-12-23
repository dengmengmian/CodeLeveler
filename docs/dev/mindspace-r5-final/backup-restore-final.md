# R5 Final Backup / Restore 验证

## 结论

对最终候选源码的审计发现并修复了 Restore 崩溃一致性、Forget 复活漏检、active lease 检查、备份隐私权限、外部编辑竞态与资产 Forget 租约窗口问题。修复后在隔离临时 Vault/State 上覆盖 10 个必需场景：正常备份/完整恢复、新 HOME 恢复、编辑中备份、备份期间 Commit/Forget 互斥、Manifest 篡改、数据文件缺失、索引损坏/重建、较旧 Snapshot 与较新 Forget 冲突、Restore 中途进程终止（真实 SIGKILL + journal 阶段注入）。全部 PASS；未使用用户真实 Vault。

## 权威与一致性模型（审计）

- **权威数据**：Vault Markdown + 受管原件（Vault 内资产目录）、`state.sqlite`（Space/Node/Revision/Source/Proposal/Attention/Asset/Observation/Tombstone/Suppression/Commit Intent）、revisions blob 存储。
- **派生数据**：`index.sqlite`（FTS/向量/资产投影）仅派生；备份明确排除，恢复后由 reconcile/rebuild 重建。
- **Snapshot 边界**：备份全程持有 Space commit scope lease；Commit/Import/Forget/Reconcile/SQLite 写入均使用同一 scope lease，备份或写操作冲突以 `Busy` 失败关闭。SQLite 使用 Online Backup API 快照并 `integrity_check=ok`、DELETE journal。
- **Restore 边界**：staging 复制 + 逐文件 BLAKE3/size 校验 + 恢复后 SQLite/space 校验；原 Vault/State 以唯一命名 displaced 目录保留不删除；失败/崩溃回滚保留原数据。

## 本轮修复的关键缺陷

| 缺陷 | 影响 | 修复 | 回归 |
| --- | --- | --- | --- |
| Restore 无 journal/无互斥锁；重试使用固定 `.r5-pre-restore-*` 名称并在开始前删除同名目录 | 进程在 swap 中途被终止后目标可能缺失/半切；重试 Restore 可能删除上次 displaced 用户数据；并发 Restore 竞争 | `RestoreJournal`（staging/swapping/applied 阶段，原子写 + 父目录 fsync） + `.r5-restore-*.lock` 文件锁 + 唯一 attempt 命名；任何阶段中断后下一次 open/preflight/restore 自动回滚或收尾；恢复时释放被杀 Restore 的 scope lease；保留并回退 backup 存储迁移 | `restore_recovers_after_process_termination_and_keeps_displaced_data`（真实 CLI 进程 SIGKILL）；`backup::restore_recovery_tests` 5 个阶段/篡改/租约/backup store 单测 |
| Restore 失败回滚时旧 `backups/` 已迁入新 state，随后清理 stage 目录可能删除全部备份 | 罕见 post-validation 失败导致备份库丢失 | 备份存储迁移纳入 post-validation 成功路径；回滚前可逆迁回 displaced state；恢复阶段统一回滚 | `recovery_undoes_backup_store_handoff_on_rollback` |
| `forget_revival_risks` 仅比对 Vault 路径/哈希与 `nodes` 表 | 较旧快照可复活已 Forget 的 external asset、Source、旧 Revision、Visual Analysis/Chunk，绕过默认阻断 | 对 tombstone 与备份 state 的 `nodes` / `sources` / `assets` / `revisions` / `asset_visual_analyses` / `asset_chunks` / asset `source_ids` 做身份/哈希/路径匹配；读取错误 fail-closed | `forget_revival_preflight_detects_forgotten_assets_sources_and_revisions` |
| Capability `restore_preflight` 未检查 active scope lease（仅 App 层额外检查）；CLI 直接 Restore 可能跨并发 Commit/Forget | 并发写入与整目录 swap 竞争 | lease 检查下沉到 capability preflight（App 层重复检查移除）；Restore 获取 lease 并在其下二次 preflight | `active_scope_lease_blocks_restore_until_released_and_restore_clears_ghosts` |
| Backup payload 由 `File::create` 产物权限（通常 0644/0755）生成，仅 manifest 0600 | 本地其他用户可读备份中的 Vault 明文/资产 | 备份目录/目录树 `0700`、文件与 SQLite 快照 `0600`；恢复 staging 同样收紧 | `backup_payload_is_owner_only` |
| 外部编辑器在备份遍历后删除/替换临时文件导致整个备份失败 | 编辑期间无法完成备份 | Vault 文件在复制前消失（NotFound）记为 manifest `excluded.reason=vanished_during_backup` 并继续；State 文件仍 fail-closed；哈希始终按实际复制字节计算 | `backup_while_vault_is_edited_stays_verifiable_and_restorable` |
| 资产 Forget 在 tombstone completion 前释放 scope lease | Backup/Commit/Reconcile 可进入半删除窗口 | `forget_asset` 在整个 completion（文件删除/index/chunk 清理）期间持有 lease | 代码审计 + `commit_and_forget_are_busy_while_backup_holds_scope_lease` 覆盖同 scope 互斥语义 |

## 10 个必需场景与结果

| # | 场景 | 本轮验证 | 结果 |
| --- | --- | --- | --- |
| 1 | 正常备份与完整恢复 | `r5_backup::backup_captures_vault_state_and_is_verifiable`、`restore_into_isolated_home_recovers_nodes_sources_and_index_is_rebuilt`、CLI `backup_verify_restore_preflight_and_new_home_restore`、真实 Desktop R5.1/R3/R4/R4.1 | PASS |
| 2 | 新 HOME 恢复 | CLI `backup_verify_restore_preflight_and_new_home_restore`（新 Vault/State + reconcile/search/asset search）；capability isolated restore | PASS |
| 3 | 正在编辑时备份 | `backup_while_vault_is_edited_stays_verifiable_and_restorable`（并发原子替换 24 文件 + 大 payload；manifest 校验通过、restore 收敛） | PASS |
| 4 | 备份期间发生知识 Commit | `active_commit_lease_blocks_backup_until_released` + `commit_and_forget_are_busy_while_backup_holds_scope_lease`（反之 commit 在 backup lease 下 Busy；释放后 Applied） | PASS |
| 5 | 备份期间发生 Forget | 同上 Forget 在 backup lease 下 Busy；`r5_backup`/`forget_safety`/`r5_quality` 覆盖 tombstone-first 与重建不复活；资产 Forget lease 修复 | PASS |
| 6 | Manifest 被篡改 | `verify_detects_payload_and_manifest_tampering`（payload 字节与 manifest checksum）→ verify invalid、preflight 阻断 | PASS |
| 7 | 数据文件缺失 | `verify_detects_missing_payload_file_and_preflight_blocks`（删除 payload 文件：verify error + preflight blocker + restore 拒绝 + 目标未变） | PASS |
| 8 | 索引损坏与重建 | `search_and_index::index_missing_or_corrupt_is_explicitly_not_ready_then_rebuilds`；Restore 不恢复索引、恢复后 reconcile/rebuild 可搜索（场景 1）；`r4_assets::rebuild_index_reincludes_assets_and_missing_index_is_reported` | PASS |
| 9 | 旧 Snapshot 与较新 Forget 冲突 | `restore_blocks_or_explicitly_overrides_forget_revival`、`restore_cli_blocks_forget_revival_until_explicitly_allowed`、新增 asset/source/revision 检测、Forget Space 隔离测试 | PASS |
| 10 | Restore 中途进程终止 | 真实 CLI Restore 进程在 staging 阶段被 SIGKILL（`.r5-restore-journal-*` 出现即终止）：目标 Vault 保持完整，重试自动恢复并完成，事后新增笔记保留在 displaced Vault；5 个 deterministic phase/篡改/租约/备份库恢复单测 | PASS |

## 证据

- `evidence/gates/test-leveler-mindspace.log`（含 16 项 `r5_backup` + 5 项 `restore_recovery_tests`）
- `evidence/gates/test-cli.log`（含 `restore_recovers_after_process_termination_and_keeps_displaced_data` 与 `legacy_memory_writes_fail_closed_when_mindspace_is_enabled`）
- `evidence/desktop-real/`、`desktop-r3/`、`desktop-r4/`、`desktop-r41/` 真实 Desktop 恢复/备份/回滚闭环
- 历史继承：`docs/dev/mindspace-r5/backup-contract.md`、`docs/dev/mindspace-r5-1/backup-*` 的 R5/R5.1 真实证据与实现保持

## 残余边界（未验证）

- 真实断电/ENOSPC/只读文件系统 fsync torture 未做操作系统级故障注入；Restore journal 依赖本地文件系统原子 rename + fsync；日志提示目录同步错误作为 warning 保留。
- 备份未加密（本地明文快照），仅通过目录/文件权限保护。
- 多 Space 共享同一 state 的 Restore 仅重绑备份 Space 的 `vault_path`，其他 Space 路径/状态不在本轮实测范围。
- 外部编辑器以非原子方式写同一文件时，备份记录实际复制字节并可在 restore 后 reconcile 收敛，但不保证多文件跨文件事务一致。