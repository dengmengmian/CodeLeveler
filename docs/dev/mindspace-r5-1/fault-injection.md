# Fault Injection / 故障恢复（R5.1）

## 结论

故障注入能力继承 R5 并在本轮回归中重新执行；本轮没有修改恢复/提交/lease 算法。覆盖重点：后台 Capture/Dream 失败不产生假成功或假提案；模型未知结果不自动重放；Restore/Backup/Cutover 中断或非法目标失败关闭且不破坏已有数据；外部编辑/删除/移动与重复事件幂等；Desktop/Runtime 执行超时结果未知提示不自动重放。

## 场景 → 机制 → 测试/证据

| 故障/场景 | 预期行为 | 覆盖测试/证据 |
| --- | --- | --- |
| Capture 时 Runtime SIGKILL / 崩溃 | 已完成页面/结果保留；未知远端结果记录 unknown，不自动重放；重启完成磁盘收敛 | `mindspace_visual_runtime_kill::real_runtime_sigkill_preserves_completed_pages_and_forget_blocks_writeback`；`r41_visual::visual_recovery_never_replays_dispatched_unknown_remote_work` |
| Organizer / Dream 进程退出/重启 | durable inbox/plan 恢复，不重复提案；不丢失 observation | `mindspace_integration::restart_recovery_imports_committed_capture_and_dreams_durable_inbox`、`restart_recovery_resumes_persisted_external_plan_without_model_call` |
| Provider 503 / 传输失败 | Observation 保持可重试；不创建假 Proposal；报告失败 | `mindspace_integration::dream_provider_failure_keeps_observation_retryable_and_creates_no_fake_proposal` |
| 非法/非结构化模型输出 | schema gate 拒绝；不写 Vault；可重试/记录 | `r41_visual::visual_output_validation_distinguishes_no_text_from_invalid_json`、`mindspace_visual::visual_schema_retry_provider_failure_and_recovery_are_explicit`、`proposal_commit::invalid_transitions_are_rejected` |
| Proposal Commit 中途失败 | 已批准状态保留，可重试；幂等提交不双写 | `proposal_commit::transient_write_failure_keeps_proposal_approved_and_retry_succeeds`、`approval_and_application_are_separate_and_commit_is_idempotent` |
| 并发审批/Competing edits | 单决定 fence；human edit 导致 conflict 保留用户字节 | `proposal_commit::concurrent_approvals_fence_a_single_decision`、`stale_base_and_external_change_conflict_without_touching_user_bytes`、`r5_quality::stale_model_proposal_conflicts_instead_of_overwriting_human_edit` |
| Backup 中断/失败 | 失败清理未完成备份目录；不留下可验证通过的部分备份；lease 阻止并发写 | `r5_backup::active_commit_lease_blocks_backup_until_released`、`backup_captures_vault_state_and_is_verifiable`、`manifest_records_hashes_and_metadata_but_never_file_bodies` |
| Backup manifest/payload 篡改 | hash/checksum 校验失败；不恢复 | `r5_backup::verify_detects_payload_and_manifest_tampering`、`preflight_rejects_unsupported_backup_version_and_different_target_space` |
| Restore 中断/失败/目标冲突 | staging 失败清理；post-swap 失败回滚 displaced；不删除 displaced；不同 Space 拒绝；Forget 复活默认阻断 | `r5_backup::restore_refuses_to_overwrite_without_replace_and_keeps_displaced_data`、`restore_blocks_or_explicitly_overrides_forget_revival`、`restore_rejects_target_state_owning_a_different_space`、`restore_into_isolated_home_recovers_nodes_sources_and_index_is_rebuilt` |
| Forgetting 中途崩溃/文件变化 | tombstone 先写后 unlink；恢复完成；变化文件 quarantine 不删除 | `forget_safety::tombstone_is_durable_before_unlink_and_recovery_completes_deletion`、`pending_tombstone_with_changed_file_is_quarantined_not_deleted`、`shared_blob_is_kept_when_still_referenced` |
| Cutover 存在活跃 lease / 未完成 intent / 配置损坏 | 预检阻断、不写配置；幂等重复 apply/rollback | cutover 单测；`mindspace_r51_maintenance`；真实 Desktop 启用/回滚/再启用 |
| Watcher 重复事件/溢出/自写 | 去抖合并；自身写入被忽略；overflow/restart 全量有界 reconcile | `mindspace_watcher::watcher_reconciles_external_edits_debounces_and_ignores_self_writes`；真实 Obsidian 幂等/无循环写入；Desktop 真机 watcher |
| Desktop 长操作超时/取消 | 超时显示结果未知，不自动重放；刷新权威状态 | `r51-mindspace-desktop.mjs` restore/cutover 状态所有路径；`knowledge.mjs` 240/300s 维护超时文案 |
| SQLite 损坏/缺失索引 | 显式 `not_ready` 并允许 rebuild；不伪造成功 | `search_and_index::index_missing_or_corrupt_is_explicitly_not_ready_then_rebuilds`；`r5_backup` |
| 磁盘不足/只读 | Restore preflight available_bytes 检查 + blocker；失败回滚 | `r5_backup` disk check 单元/预检路径；本轮未注入真实 ENOSPC（见缺口） |
| 网络断开/超时/429 | Provider 失败不伪造成功；Retry 策略保持；本轮真实 A/B 捕获到单次 provider 传输失败并如实记录在 gate error | `organizer-ab-results.md` R2 `S079` 失败样本；provider 既有重试测试（未改） |

## 本轮新验证

- `mindspace_r51_maintenance`：真实 Runtime 命令路径的 usage、Cutover preflight/apply/rollback、Backup create/list/verify、Restore preflight（replace 阻断→可恢复）、Restore apply（displaced + 重建索引 + 搜索）全部通过。
- 真实 Desktop R5.1：Restore/Cutover 确认与执行、displaced 证据、回滚与再启用、reload persistence 通过。
- 真实 Obsidian：外部批量创建/修改/移动/删除、重复 reconcile 幂等、自写无循环、`.obsidian` 未改、重启一致。
- Organizer 真实 A/B R2 捕获一次 provider 传输错误：如实计为 gate error，未伪造成功；后续轮次正常。

## 未注入/未覆盖

- 真实断电/磁盘满（ENOSPC）/文件系统只读的 OS 级注入未本轮执行（R5 也仅覆盖错误路径单元/预检）。
- 真实 Provider 429/超时的专项长时间故障注入未重跑（既有 provider 重试测试未改；A/B 单次传输错误为自然发生样本）。
- 真实恶意 Markdown/OCR Prompt Injection 对抗样本未联网测试。
- 跨平台（Windows/Linux）崩溃恢复未测。
