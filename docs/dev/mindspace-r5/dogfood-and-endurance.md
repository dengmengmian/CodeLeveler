# Dogfood 与有界运行/恢复

## 已执行

- **真实 Provider 产品场景（有界）**：`leveler-cli/tests/mindspace_real_product.rs`（真实 daemon + 真实 DeepSeek + 真实 `leveler` 二进制）覆盖真实 Turn → Capture → Dream/Organizer Proposal → CLI 审批/Commit → 新 Session Recall；R5 追加真实 Provider usage 分 lane 统计、备份/恢复真实知识并 Recall、CLI rollback/cutover re-apply。见 `real-provider-acceptance.md` 与日志。
- **真实 Provider 视觉/OCR（有界）**：`leveler-app/tests/mindspace_visual_real_provider.rs`（真实图片 OCR、扫描 PDF OCR、理解）复跑，扫描 PDF/图片派生 chunks 进入同一 FTS/Recall/Organizer/Forget。
- **确定性重启/恢复**：`mindspace_scheduler`、`mindspace_watcher`、`mindspace_switch`、`vault_consistency`、`r3_direct_and_attention::reassessment_attempt_is_persisted_idempotent_and_recovered_after_restart`、`r5_backup`/CLI restore、既有 `mindspace_visual_runtime_kill`（真实 SIGKILL 恢复、unknown 不重放）验证重启后状态与未完成工作。
- **时间跨度回放/合成负载**：`r5_scale` 以固定 seed 生成 1k/5k/10k 节点+关系/revision/source/observation/proposal/attention/asset/chunk/OCR/tombstone，执行 reconcile/索引重建/搜索/Recall/审批提交；属于可复现合成规模负载，不是真实多日时长。

## 明确未验证

- 没有连续多日（如 7×24h）真实用户/模型 Dogfood 观测窗口；不将 1 小时内的回放或合成负载称为“长期运行 7 天”。
- 未使用用户真实 Vault/旧 Memory 数据做破坏性 dogfood；所有测试使用隔离 HOME/Vault/state 与自建 fixture。
- Windows/Linux 真机长期运行未测。

## 结论

`LONG_RUNNING_STABILITY = PARTIAL`（有界真实运行+确定性重启恢复通过；连续多日真实 dogfood NOT_TESTED）。
`REAL_DOGFOOD = PARTIAL`（真实 Provider 有界产品闭环 PASS；多日真实使用未覆盖）。
