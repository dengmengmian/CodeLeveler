# Fault Injection 与并发回归

| 故障/并发场景 | 覆盖测试/实现 | 结果 |
| --- | --- | --- |
| 运行时 SIGKILL / 重启恢复 | 既有 `leveler-cli/tests/mindspace_visual_runtime_kill`（真实 SIGKILL：页 1 保留、页 2 unknown 不重放、显式重试幂等、在途 Forget 延迟响应不写回） | 既有测试通过（见全量/靶向日志） |
| Worker 异常退出 / 未完成 Dream / reassessment | `r3_direct_and_attention::reassessment_attempt_is_persisted_idempotent_and_recovered_after_restart`、`mindspace_scheduler`、recover_intents/recover visual | PASS |
| SQLite Busy / 并发写入 | 备份/恢复/Commit/Forget/Import 共享 Space scope lease；`r5_backup::active_commit_lease_blocks_backup_until_released`；SQLite busy_timeout + WAL/lease | PASS |
| 备份文件损坏/篡改、manifest 篡改 | `r5_backup::verify_detects_payload_and_manifest_tampering` | PASS |
| SQLite state 损坏/丢失 | `restore_preflight` 校验备份 state integrity/schema；目标 state 不可读阻断/回滚允许仅改路由；`vault_consistency` / index corrupt tests | PASS |
| Vault 文件丢失/外部编辑/移动/重命名 | `vault_consistency` 12 tests（100 文件批改移动删除、rename/move/link/缺失/冲突） | PASS |
| 原件移动/缺失/外部引用变化 | `r4_assets`（relocate/missing/external reference/extract/forget/crash windows） | PASS |
| Index 损坏/删除/重建 | `search_and_index::index_missing_or_corrupt_is_explicitly_not_ready_then_rebuilds`、`r4_assets::rebuild_index_reincludes_assets_and_missing_index_is_reported`、恢复后 reconcile/重建 | PASS |
| 备份/恢复/Cutover 中断与失败回滚 | restore staging + hash 校验 + displaced rename 回滚；cutover 预检阻断 + 原子配置更新 + journal | 通过单元/集成测试；进程 SIGKILL 中断在这些窗口未单独注入（见限制） |
| 未完成 Cutover / 配置并发修改 | `provider_config::update_at` 文件锁+验证+原子替换；preflight 阻断 active lease/intent；invalid config 不改写 | PASS |
| Provider 超时/429/二进制无效响应/未知远端结果 | 既有 `mindspace_visual` 测试（schema retry、unknown 不重放、cancel/recovery、预算）、`r41_visual`；真实 Provider 超时/断连未注入 | 确定性 PASS；真实网络故障 NOT_TESTED |
| 权限撤销 | 既有 `r3_space_queries_reject_unknown_and_read_denied_spaces`、File-tool VaultPolicy `access` | 既有 PASS |
| 两个客户端同时修改同一 Node | 既有 CAS/expected hash+revision 冲突测试（`r3_direct_and_attention`、`proposal_commit`、R4.1 Desktop E2E） | PASS |
| Dream/Organizer/审批/Commit/Index Rebuild/备份重叠 | lease 互斥 + 幂等提案 + 冲突检测；备份/恢复与 cutover 预检测试 | PASS（确定性） |

## 已知缺口（保留）

- 真实 SIGKILL 精确落在 restore 交换窗口/备份写入中/Cutover 配置替换瞬间未做逐点注入（逻辑有 staging/rename 回滚；断电级 fsync 边界未做 torture）。
- 真实 Provider 429/断连下的整个 R5 Cutover/Backup 组合未长时压测。
- 磁盘满（ENOSPC）仅由 preflight `statvfs` 检查覆盖预算不足；未在真实满盘上注入写入失败。
- 既有 FullAccess Shell 行为按用户决定保持不变；不新增 Shell 命令过滤/强制沙箱/Vault Deny Mount（非 R5 blocker）。
