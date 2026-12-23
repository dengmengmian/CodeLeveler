# Memory Cutover / Rollback / Backup 验证（R5.1）

## 结论

Legacy Memory ↔ MindSpace 受控切换、回滚、再启用，以及一致备份、校验、恢复预检、恢复执行（含 displaced 保护与索引重建）在 Runtime typed 命令、CLI 与真实 Desktop UI 三层通过。切换只修改 `[mindspace].enabled` 配置开关，不迁移、不删除任一后端数据；默认配置保持；旧数据在一次完整生命周期后保持原样。真实 Desktop 以隔离 HOME 完整走过 `Legacy → 启用 MindSpace → Capture/Dream/Commit → 新 Session Recall → Backup → Restore → Rollback → Re-apply → Reload`。

## 受控切换契约（`leveler-app/src/mindspace/cutover.rs`）

- **Preflight**（只读）：校验全局配置 TOML 可解析、`[mindspace]` 路径合法、MindSpace state/index ready（`index_status=ready`）、无未完成 commit intents/critical intents、无 pending tombstones/adoptions、无进行中 visual/import、无 active scope leases、legacy rollout 状态；任一阻断返回 `blockers` 且不写配置。
- **Apply/rollback**：通过 `provider_config::update_at` 原子替换注册配置（保留注释、未知表与 `[memory]`），写入无正文 cutover journal（state/cutover），验证写后配置确实持久化；幂等（already_applied/already_legacy 不重写文件）；失败不半写。
- **数据保留**：只切路由；Legacy `~/.leveler/memory` 与 MindSpace Vault/state 均不迁移/不删除；验证了 Legacy sentinel 与 MindSpace Vault 在 cutover/rollback/re-apply 后逐字节保留。
- **无重复 Recall/双写**：路由互斥由既有 `knowledge_route` 单一 owner 决定；`mindspace_switch` 真实模型回合测试证明切换后只捕获到目标后端、不回填另一后端。

## 备份/恢复（capability + Runtime + Desktop）

- 备份：SQLite Online Backup API 快照 + integrity_check；Vault/state 文件 BLAKE3 manifest（含 manifest 自身 checksum），不包含正文（仅哈希/元数据）；held scope lease 防止并发写；失败清理未完成备份目录。
- 校验：重算 manifest checksum 与文件哈希、State DB 完整性与 Space 身份；篡改 payload/manifest 被拒绝。
- 恢复预检（只读）：备份校验、目标 Vault/State 是否非空、`replace_existing` 要求、目标 Space 身份匹配、磁盘空间、Forget 复活风险（默认阻断，显式 `allow_forget_revival` 才覆盖并告警）、离线目标 post-backup forget unknown 提示；R5.1 Runtime 额外拒绝存在 active scope lease 的恢复。
- 恢复执行：staging 复制并逐文件哈希校验 → 现有 Vault/State 移位保留（displaced，不删除）→ 替换 → 清 scope locks → 重绑 Vault 路径 → 后置校验失败则回滚 displaced → 重建派生索引；失败保留 staging 清理。
- 真实 Desktop 观测：恢复前创建的新笔记在恢复后 Vault 中消失、displaced 目录中保留；Backup/State 包含原知识；恢复后搜索重建索引命中；UI 显示 displaced 路径与 warnings。

## 真实验证路径

1. `cargo test -p leveler-app --test mindspace_r51_maintenance`：Runtime typed 命令级全链路（Backup 创建/列表/校验、恢复阻断→replace→恢复、displaced、索引重建搜索、cutover enable/rollback、usage 过滤分组）。结果见 `full-regression-report.md`。
2. `r51-mindspace-desktop.mjs` 真实 Desktop UI 流程：`evidence/desktop-real/r51-real-evidence.json`（`passed=true`，回滚/再启用结果与配置逐字节验证，Legacy sentinel 保留，MindSpace Vault 保留，reload persistence）。
3. 真实 Provider CLI 产品闭环/R5 继承测试：`mindspace_r5_commands`、`mindspace_switch`、`mindspace_integration`（最终回归中重跑）。
4. capability 安全测试：`r5_backup`（tamper/version/space/lease/forget revival/displaced/external ref）、`forget_safety`、`proposal_commit`。

## Gate

- `CUTOVER_PREFLIGHT = PASS`
- `MEMORY_CUTOVER = PASS`
- `MEMORY_ROLLBACK = PASS`
- `NO_DUAL_WRITE = PASS`
- `NO_DOUBLE_RECALL = PASS`
- `LEGACY_DATA_PRESERVATION = PASS`
- `BACKUP_CONSISTENCY = PASS`
- `RESTORE_CORRECTNESS = PASS`
- `FORGET_RESTORE_SAFETY = PASS`
- `CRASH_RECOVERY = PASS`（详见 `fault-injection.md`；真实断电/进程 SIGKILL 在故障注入测试中覆盖）
- 未验证：跨平台 Windows/Linux、真实 Provider 断电窗口；见 `remaining-gaps.md`。
