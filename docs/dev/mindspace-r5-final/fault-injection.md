# R5 Final 故障注入与并发恢复

## 结论

本轮在隔离环境覆盖 Restore 进程终止、SQLite/Space lease 互斥、Commit/Forget/Backup 竞争、Visual 延迟响应与 Forgotten 资产、崩溃恢复 intent/import/tombstone、Manifest/Payload 篡改与缺失、Index 损坏重建、Cutover 原子配置失败关闭等确定性故障路径。未做真实断电、ENOSPC、Windows/Linux OS 级故障注入，均列入缺口。

## 场景与结果

| 场景 | 注入 / 测试 | 结果 | 证据 |
| --- | --- | --- | --- |
| Restore 进程中途终止 | 真实 CLI `mindspace backup restore` 在 staging 阶段（出现 `.r5-restore-journal-*`）被 SIGKILL；随后重试 | PASS：目标保持完整，journal/lock 恢复并释放被杀 Restore lease，重试成功，post-backup 用户数据保留在 displaced Vault | `mindspace_r5_commands::restore_recovers_after_process_termination_and_keeps_displaced_data` |
| Restore swap 任意阶段崩溃 | 单测人工构造 `staging` / `swapping-原目录已移` / `swapping-vault 已换入` / `applied` / backup store 已迁移 / 篡改 journal | PASS：回滚还原原 Vault/State，保留 displaced，applied 收尾保留新数据，篡改 fail-closed 不动文件，lease 释放 | `backup::restore_recovery_tests` 5 tests |
| 并发 Restore 互斥 | `.r5-restore-*.lock` 独占文件锁（非阻塞 Busy）；目标冲突返回 Busy | PASS（代码/单测锁路径；未做双进程 GUI 压力） | `backup.rs`、`restore_recovery_tests` |
| 活跃 scope lease 阻止 Backup | 持有 scope lease 时 `create_backup` 返回 leased Busy；释放后成功 | PASS | `r5_backup::active_commit_lease_blocks_backup_until_released` |
| 活跃 lease 阻止 Restore | 持有 scope lease 时 preflight blocker + restore 拒绝；释放后成功且不留下幽灵 lease | PASS | `r5_backup::active_scope_lease_blocks_restore_until_released_and_restore_clears_ghosts` |
| 备份期间 Commit/Forget | backup lease 持有期间 `commit_proposal`/`forget` 均 Busy；释放后 commit Applied 且不被覆盖 | PASS | `r5_backup::commit_and_forget_are_busy_while_backup_holds_scope_lease` |
| Asset Forget 半删除窗口 | `forget_asset` 持有 lease 到 tombstone completion；Forget tombstone-first 与 quarantine 既有测试 | PASS（代码审计 + 同 scope 互斥测试） | `asset_import.rs`、`r4_assets::forget_asset_is_tombstone_first...`、`forget_safety` |
| Visual 在途延迟响应 after Forget | 真实 Runtime SIGKILL 场景：OCR 请求 in-flight 时 Forget Asset，延迟响应不写回、索引无结果、无关资产保留 | PASS | `mindspace_visual_runtime_kill::real_runtime_sigkill_preserves_completed_pages_and_forget_blocks_writeback`（CLI tests） |
| Visual/Commit Intent/Asset Import 崩溃恢复 | 既有 crash windows/recovery：只恢复验证过的字节，不重放 unknown remote；intent roll-forward/abort/conflict；tombstone 恢复 completion；pending tombstone 文件变更 quarantine | PASS | `r4_assets::crash_windows_recover_only_verified_bytes...`、`r41_visual::visual_recovery_never_replays_dispatched_unknown_remote_work`、`proposal_commit`、`forget_safety::tombstone_is_durable_before_unlink...` |
| Manifest/Payload 篡改 | payload 字节篡改 + manifest checksum 修改 | PASS：`verify_backup valid=false`，preflight 阻断 | `r5_backup::verify_detects_payload_and_manifest_tampering` |
| 数据文件缺失 | 删除 backup payload 文件 | PASS：verify 报 missing，preflight blocker，restore 拒绝，目标未变 | `r5_backup::verify_detects_missing_payload_file_and_preflight_blocks` |
| 备份期间 Vault 文件消失 | 并发外部原子替换/临时文件在扫描后消失 | PASS：记录 `vanished_during_backup` excluded，不使整个 backup 失败；恢复字节与 manifest hash 匹配并可收敛 | `r5_backup::backup_while_vault_is_edited_stays_verifiable_and_restorable` |
| Index 缺失/损坏 | 删除/破坏 `index.sqlite` 后显式 not_ready，再重建 | PASS | `search_and_index::index_missing_or_corrupt_is_explicitly_not_ready_then_rebuilds`、`r4_assets::rebuild_index_reincludes_assets_and_missing_index_is_reported` |
| Cutover 配置并发/损坏 | 无效 TOML、active lease、pending commit intent、损坏 config 不改写；原子更新保留注释/其他表；幂等/回滚 | PASS | `mindspace::cutover` 单测 4、CLI cutover 测试、`mindspace_r51_maintenance` |
| Legacy 路由 fail-closed / 窄窗口竞争 | enabled 但不可用时 `/remember`、QueryMemory、Legacy 命令/CLI 写入不触碰 Legacy；Capture worker 退出窗口 kick 重入状态机 | PASS | `mindspace_r5_final_routing`、`memory_disabled_integration`、`capture_worker_slot_tests` 2 tests、真实 R3/R4/R4.1 Desktop |
| SQLite Busy/并发写入 | busy_timeout + WAL/DELETE 策略 + lease；上述 Busy 测试 | PASS（确定性） | `r5_backup`、`state`/`proposal_commit` |
| Secret/不可信输入 | 捕获 sanitize、proposal secret 拒绝、文件工具禁止写 managed Vault | PASS | `mindspace_integration::captured_secret_shapes...`、`file_tools_cannot_directly_write...`、`proposal_commit::secret_content_is_rejected...` |

## 未注入/未验证

- 真实 OS 断电 / 进程 SIGKILL 精确落在 `rename` syscall 之间的每个微点与 ext4/APFS fsync torture 未做；使用 journal 阶段单测与 staging 真 SIGKILL 组合覆盖。
- 真实 ENOSPC / 只读文件系统 / 磁盘 I/O 错误注入未做；仅 preflight 容量检查与失败清理代码路径。
- 真实 Provider 超时/429/断连全链路未做长时故障压测（确定性 mock 响应/重试/unknown remote 测试通过）。
- Windows/Linux 崩溃恢复与文件锁未测。
- 恶意 Prompt Injection / 恶意 OCR 在线对抗样本未在真实 Provider 上产生攻击链验证；覆盖为确定性 corpus gate + 不可信数据包装 + 隔离。
- Desktop 真实网络断线/重连未单独注入（`reload_persistence` 与既有连接完整性回归覆盖）。