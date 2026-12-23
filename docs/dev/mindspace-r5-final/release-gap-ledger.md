# R5 Final 缺口与发布阻塞台账

## 结论

本轮结论限定在 **macOS arm64 本地 V1** 的 MindSpace 后端可靠性、恢复、旧记忆切换与现有产品功能正确性。未完成的长时验收、跨平台、正式打包/安装/签名、UI V1 设计与若干安全/性能边界均单列；不将 `LOCAL_V1_ENGINEERING = CLOSED` 解读为可正式发布。

## 暂缓 / 未运行（用户明确或本轮未执行）

| 项 | 状态 | 说明 |
| --- | --- | --- |
| 24h Runtime Soak | **DEFERRED / NOT_RUN** | 用户暂缓；`scripts/r51_runtime_soak.py` 保留未启动 |
| 3 自然日 Dogfood | **DEFERRED / NOT_RUN** | 未把压缩回放冒充多日 dogfood |
| 完整 100 对话 / 10 编码任务 A/B | **NOT_RUN** | 继承 R5.1 3 模式×7 任务真实烟雾；不冒充完整矩阵 |
| Windows / Linux 运行时与权限/崩溃恢复 | **NOT_TESTED** | 仅 macOS arm64 实测 |
| 正式打包安装 / 签名 / Release 实验室 | **NOT_TESTED** | 未 push / tag / release / 替换 `/opt/homebrew/bin/leveler`；未跑 `release_check.py` / `rc_check.py` |
| UI V1 并行重设计 | **NOT_ACCEPTED** | 独立工作线进行中；本轮只验证现有 Desktop UI 功能正确性并提供稳定 Runtime/Protocol 基线 |

## 已知产品边界（非本轮新增阻塞，继续披露）

| 缺口 | 影响 / 现状 | 证据 |
| --- | --- | --- |
| 20k 默认完整扫描不支持 | 默认 `max_scan_files=10,000`；>10k Vault 明确 `truncated` warning，不假装完整索引。20k 仅历史基准在显式 `R5_SCALE_MAX_SCAN_FILES=25000` 下通过，产品 TOML 未暴露该配置 | `release-scale-benchmark.md`（R5.1，继承）；本轮 1k/5k/10k 重跑 |
| 跨语言语义召回 | Recall 为词法 FTS + 同语言 fallback；中文查询英文笔记仍可能无结果；不宣称多语言语义检索 | R5.1 `remaining-gaps.md`、本轮中文 fallback 回归 |
| Desktop 首次初始化仍需 CLI/TOML | `mindspace init` 与 `[mindspace]` 初始路径配置仍需 CLI/配置；Desktop 负责之后运维/切启/备份恢复/用量 | `real-product-acceptance.md` |
| Desktop 英文 UI 本地化不完整 | 现有 `renderer.mjs` 文案中文为主；知识内容/召回支持中英文 | R5.1 `remaining-gaps.md` |
| Obsidian 兼容范围 | 真实 Obsidian 1.9.12 隔离 profile/vault 26/26；未覆盖社区插件生态、iCloud/Syncthing、移动端、所有配置变体 | 本轮 `evidence/obsidian/` |
| 备份未加密 | 本地明文快照 + BLAKE3 manifest 校验；依赖本机磁盘/目录权限（本轮已收紧为 0700/0600） | `backup-restore-final.md` |
| Forget 复活保护空目标边界 | 恢复旧备份到全新/离线目标时，目标无 tombstone 历史，只能给 `post_backup_forget_unknown=true` 警告；不谎称可识别备份后删除 | `backup-restore-final.md` |
| 多 Space 共享 state 的 Restore | 仅重绑备份 Space 的 vault_path；其它 Space 路径/状态未本轮实测 | `backup-restore-final.md` |
| Legacy `memory` CLI status/show | 仅只读 Legacy 诊断；写命令在 MindSpace enabled 时拒绝 | `cutover-rollback-final.md` |
| Legacy 自动 Capture worker 同类竞争 | 本轮只修复 MindSpace Capture worker 的 rerun slot；Legacy 代码未改，行为与 R5.1 一致 | `legacy-regression.md` |
| Desktop 现有 UI 整页刷新点击竞争 | 真实 R3 验收两次出现后台状态刷新替换 DOM 导致 Playwright 点击 tab 超时/拦截；数据与事件正常，重试可通过；本轮不改 UI 布局，属 UI V1 重设计范围 | `real-product-acceptance.md`、`ui-parallel-interface-contract.md` |
| Desktop 真实断线/重连注入 | 本轮未新增断网注入；由 `reload_persistence`、既有连接完整性回归与 main 既有测试覆盖 | 22 项验收说明 |
| 真实恶意 Prompt Injection / 恶意 OCR 在线对抗 | 无真实对抗样本；确定性 gate + 不可信数据包装 + 隔离覆盖 | `fault-injection.md` |
| ENOSPC / 断电 / 只读文件系统 | 未做 OS 级注入；仅容量 preflight、失败清理、restore journal 阶段单测与 SIGKILL staging | `fault-injection.md` |
| FullAccess Shell | 保持既有行为，本轮不新增 Vault Shell 写隔离（文件工具已禁止直接写 managed Vault；Shell 处 FullAccess 用户明确授权语义） | `AGENTS.md`、R5.1 安全回归；本轮未改变 Shell 权限 |
| 全局 rustfmt 基线 | `cargo fmt --all -- --check` 仍因 5 个未修改既有文件失败（`proposal.rs`、`user.rs`、`r3_direct_and_attention.rs`、`r3.rs`、`mindspace_commands.rs`）；本轮改动文件全部通过 | `evidence/gates/fmt-workspace.log`、`fmt-touched.log` |
| 完整 workspace 全量测试 | 本轮按验证策略执行 workspace check/clippy/arch、受影响 tests、TUI full、Coding Agent、Desktop；未跑 `cargo test --workspace --all-features` 全矩阵与外部 Release 实验室 | 验证策略 |
| 性能长时资源 | 仅合成确定性语料 1k/5k/10k（+历史 20k raised）；未测真实复杂资产/超大附件/100k watcher 风暴、长时间内存泄漏（Phase 6 暂缓） | `performance-final.md` |
| 性能长 PDF/OCR 上限 | 代码上限 64MiB 单资产、PDF ≤2000 页、单页解压 8MiB、视觉输出 256KiB、chunk ≤512 / 文本 ≤4M chars、预览 ≤8MiB；测试覆盖 bounded/partial，但未在真实超大文档压测 CPU/内存上限 | `performance-final.md` |
| 备份期间大文件租约租期 | Backup lease 时长 `commit_lease_secs.max(30)+270s` 且无自动续期；超大 Vault 备份超过该时长理论上可能失去互斥（本轮 10k/资产规模远低于；披露为潜在边界） | 代码审计 |

## 发布判断

- `LOCAL_V1_ENGINEERING = CLOSED`（仅 macOS 本地已验证范围；见 `acceptance-matrix.md`）。
- `MEMORY_CUTOVER_READINESS = READY`（受控切启/回滚/fail-closed 有真实与自动证据；不表示已替用户切换安装）。
- `RELEASE_READINESS = NOT_GO`：Phase 6 未执行、Windows/Linux 未测、正式打包/安装/签名与 Release 实验室未跑、UI V1 未验收；不能因本地 V1 关闭宣称可发布。