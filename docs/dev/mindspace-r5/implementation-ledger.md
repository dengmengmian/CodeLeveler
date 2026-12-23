# R5 Implementation Ledger

## 代码变更（branch `mindspace-r5`，基于 main `a93a781a`）

| 模块 | 变更 | 说明 |
| --- | --- | --- |
| `capabilities/leveler-mindspace/src/backup.rs`（新增） | 一致备份/校验/预检/恢复 | Online SQLite backup API 快照、manifest + BLAKE3、lease 边界、staging+displaced 回滚、Forget revival 阻断/显式覆盖、路径重绑、外部引用记录；无新加密协议 |
| `capabilities/leveler-mindspace/src/error.rs` | 新增 `BackupInvalid` | 备份/恢复 fail-closed 语义 |
| `capabilities/leveler-mindspace/src/state.rs` | `count_sources`, `count_suppressed_fingerprints`, `list_active_scope_leases` | 供备份摘要与 Cutover 预检只读诊断，无 schema 变更 |
| `capabilities/leveler-mindspace/Cargo.toml` + `Cargo.lock` | 启用已有 rusqlite `backup` feature | 无新 crate/供应链依赖；Cargo.lock 仅记录 leveler-cli 新增 workspace 依赖 leveler-memory（既有路径 crate） |
| `capabilities/leveler-mindspace/tests/r5_backup.rs` | 10 tests | 备份/恢复/篡改/lease/外部引用/Forget 保护/隐私 |
| `capabilities/leveler-mindspace/tests/r5_quality.rs` | 2 tests | 多 Space forget 隔离与不复活；旧模型提案不覆盖人工编辑 |
| `capabilities/leveler-mindspace/tests/r5_scale.rs` | 1 ignored benchmark test | 1k/5k/10k 确定性合成规模基准（关系/source/observation/proposal/attention/asset/chunk/OCR/tombstone） |
| `runtime/leveler-runtime-storage/src/model_request_repo.rs` + `lib.rs` | `ModelUsageKindSummary` + `summarize_by_kind` | 只读按 lane 聚合真实 Provider 账本；未改写入/迁移语义；新增单测 |
| `products/codeleveler/leveler-cli/src/cli.rs` / `main.rs` / `mindspace_cmd.rs` | 新 CLI 子命令：`mindspace backup create/list/verify/restore`、`mindspace cutover preflight/apply/rollback/status`、`mindspace usage` | preflight 默认 dry-run；apply 显式；JSON 输出；退出码明确 |
| `products/codeleveler/leveler-cli/src/mindspace_cutover.rs`（新增） | Cutover 预检/原子切换/回滚/journal/测试 | 复用 `provider_config::update_at` 锁+校验+原子替换；不改默认配置/不迁移数据 |
| `products/codeleveler/leveler-cli/tests/mindspace_r5_commands.rs`（新增） | 4 process-level tests | 备份/篡改/恢复/forget 保护、Cutover 全流程、Usage 空账本 |
| `products/codeleveler/leveler-cli/tests/mindspace_real_product.rs` | R5 追加真实 Provider 验收段 | 账本 lane 统计、备份/恢复真实知识 Recall、rollback/re-apply |
| `docs/dev/mindspace-r5/**` | 报告与脱敏证据 | 仅文档/测试日志；无密钥、无用户真实数据 |

## 明确未改

- 未修改 `runtime/` 核心、`domains/coding/`、Coding Agent loop、Organizer 算法/Prompt、R3/R4/R4.1 存储/协议/Desktop/客户端 UI。
- 未修改安装 `~/.leveler/config.toml` 默认值、`/opt/homebrew/bin/leveler` 或用户真实 Vault/Memory。
- 未 Push / Tag / Release / 创建 R6。
- 未清理 main worktree 中其他任务 31 项未提交改动。

## 提交计划（本地 branch）

1. `feat(mindspace): add consistent backup and guarded restore`
2. `feat(mindspace): add controlled legacy memory cutover and rollback`
3. `feat(memory): add usage lane accounting and R5 regression tests`
4. `docs(mindspace): record R5 closure report and evidence`

（最终 Commit/Tree/SHA 见 `report.md` 收尾段。）
