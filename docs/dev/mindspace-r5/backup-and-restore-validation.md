# Backup / Restore 验证

## 覆盖范围与证据

| 场景 | 实现/测试 | 结果 |
| --- | --- | --- |
| 完整备份（Vault Markdown + 受管原件 + state.sqlite 在线快照 + revisions/capture/conflicts） | `r5_backup::backup_captures_vault_state_and_is_verifiable` | PASS |
| 备份 manifest 只含路径/哈希/计数，不含正文 | `r5_backup::manifest_records_hashes_and_metadata_but_never_file_bodies` | PASS |
| 在线 SQLite 快照（`rusqlite::backup` + DELETE journal + integrity_check） | 每个备份的 `state.sqlite` 快照校验；`verify_backup` | PASS |
| 活跃 commit lease 阻断备份，释放后成功 | `r5_backup::active_commit_lease_blocks_backup_until_released` | PASS |
| payload 篡改 / manifest 篡改检出 | `r5_backup::verify_detects_payload_and_manifest_tampering` | PASS |
| 恢复到隔离新 Vault/state（新 HOME），状态/原件/索引重建后搜索 | `r5_backup::restore_into_isolated_home_recovers_nodes_sources_and_index_is_rebuilt` | PASS |
| 恢复不覆盖现有数据：无 `replace` 阻断；`replace` 保留 displaced 原数据 | `r5_backup::restore_refuses_to_overwrite_without_replace_and_keeps_displaced_data` | PASS |
| 目标 Space 身份不一致阻断 | `r5_backup::restore_rejects_target_state_owning_a_different_space` | PASS |
| 版本/Schema 不兼容阻断 | `r5_backup::preflight_rejects_unsupported_backup_version_and_different_target_space` | PASS |
| 外部引用不复制、只记录身份/可用性 | `r5_backup::backup_records_external_reference_without_copying_it` | PASS |
| CLI `backup create/list/verify/restore` preflight 默认 dry-run、`--apply` 恢复、新环境搜索与资产提取数据恢复 | `leveler-cli/tests/mindspace_r5_commands.rs::backup_verify_restore_preflight_and_new_home_restore` | PASS |

## 失败历史

- 初版 `verify_backup` 误用 `PRAGMA user_version` 判断 state schema，而 MindSpace schema 版本存于 `meta.schema_version`；首轮测试 5/6 失败暴露该问题，改为读取 meta 后全部通过。
- 初版恢复把备份快照期间持有的备份 scope lease 原样写回目标 state（owner 非 pid 前缀被视为存活），导致恢复后 `reconcile` 无限 `Busy`；修复为备份租约使用 `{pid}-backup-*` 形式，且恢复交换后清除快照中的 scope locks。
- 初版恢复保留旧 Vault 绝对路径，新环境旧路径仍存在时 `open_existing` 拒绝；修复为恢复后重绑 Space `vault_path` 到目标 canonical 路径并写审计。
- 初版恢复测试重新写入 pre-frontmatter 原文导致 payload 哈希校验失败（测试夹具错误），按备份后实际字节恢复后通过。

## 证据

- `evidence/r5-backup-tests.log`
- `evidence/cli-r5-commands.log`
