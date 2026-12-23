# R5 Final Memory Cutover / Rollback / 单一路由

## 结论

完整验证 `Legacy → Preflight → MindSpace → Capture/Dream/Recall → Rollback → Legacy → Re-enable MindSpace` 闭环：切换只修改 `[mindspace].enabled`，不迁移/不删除任一后端数据；Runtime 只按 `KnowledgeRoute` 单一路由注入与写入记忆。本轮修复了 MindSpace enabled（含 fail-closed）时 `/remember` 回退 Legacy、QueryMemory 投影 Legacy、Legacy 管理命令（Dream/Flush/Toggle/Forget/Read）绕过路由、CLI `leveler memory remember/forget` 写 Legacy，以及 Capture worker 退出窗口丢失新 turn 的 wakeup 竞争。

## 路由权威

- `[mindspace].enabled=true` 且 Space/state/index 可用 → `mindspace`。
- `enabled=true` 但不可用 → `disabled`（fail-closed，不注入/写入 Legacy，不创建 MindSpace state）。
- `enabled=false` 且 `[memory].rollout != off` → `legacy_memory`。
- `enabled=false` 且 `rollout=off` → `disabled`。
- 同一 Workspace/Session 任一时刻只有一个权威后端；自动 capture/recall/prompt 注入由 `KnowledgeRoute` 统一决定；显式 `/remember` 在 MindSpace enabled 时总进入 MindSpace Inbox（不可用时返回失败，不写 Legacy）；Legacy rollout off 时显式 `/remember` 仍写 Legacy（既有契约保留）。

## 本轮修复清单

| 缺陷 | 修复位置 | 行为 |
| --- | --- | --- |
| MindSpace enabled 但不可用时 `QueryMemory` 回退 Legacy 状态；`/remember` 写 Legacy | `leveler-app/src/interactive.rs` | QueryMemory 始终返回 `rollout="mindspace"`（`enabled=false` when fail-closed）；RememberMemory 在 enabled 时进入 MindSpace 路径（不可用即失败） |
| Legacy `RunMemoryDream` / `FlushMemory` / `ToggleMemory` / `ForgetMemory` / `ReadMemoryFile` 在 MindSpace 模式下仍可读取或驱动 Legacy 管线 | `leveler-app/src/interactive.rs` | enabled 时 fail-closed，返回 `ok=false` 且 message 明确说明 MindSpace 生效；不触碰 Legacy 文件/模型请求 |
| CLI `leveler memory remember/forget` 在 MindSpace enabled 时仍改写 Legacy 目录 | `leveler-app/src/config_manager.rs`、`leveler-cli/src/memory_cmd.rs` | 写入命令返回非 0 并提示使用 MindSpace 或先回滚；`status/show` 保留只读诊断 |
| MindSpace Capture worker 退出时（claim 空→释放 slot 窗口内）新 turn 入队会丢失唤醒 | `leveler-app/src/mindspace/mod.rs` | worker slot 增加 `rerun` 标记；退出时发现新 kick 则重新 drain；取消的 worker 不重跑；真实 R3/R4/R4.1 Desktop 连续 turn 均完成 Capture→Dream→Proposal |
| Restore 预检 active lease 仅在 App 包装层检查，CLI 直接恢复不一致 | `leveler-mindspace/src/backup.rs`、`maintenance.rs` | Lease/中断 journal 检查统一到 capability 预检；App 重复检查删除 |
| 中断 Restore 后 App 打开/再次应用可能读到缺失/半切状态 | `leveler-mindspace/src/backup.rs`、`service.rs`、`leveler-app/mindspace/mod.rs`、`maintenance.rs` | `open_existing`、App `resolve_binding`、CLI `restore_backup`、Desktop `apply_restore` 前自动恢复；不改写配置或 Legacy 数据 |

## 必需验证矩阵

| 检查 | 验证 | 结果 |
| --- | --- | --- |
| Disabled 不执行自动记忆 | `memory_disabled_integration`（3 tests：off 不创建 memory/不注入/不调用模型；显式 remember 例外；toggle 不能启用 off） | PASS |
| Legacy 不写 MindSpace | `mindspace_disabled::default_disabled_mindspace_keeps_legacy_memory_and_creates_no_state`；`mindspace_switch` Legacy turn 后 MindSpace state 无对应 observation | PASS |
| MindSpace 不双写 Legacy | `mindspace_switch::backend_switch_never_dual_writes_or_backfills_the_other_backend`；`mindspace_r5_final_routing`（Legacy sentinel 字节保持、无 Legacy 写入）；真实 Desktop `legacy_memory_files=0` | PASS |
| 每个 Session 只注入一个权威后端 | `mindspace_fail_closed` + `mindspace_disabled` + `mindspace_switch` + prompt inspection（`recalled_memory_is_framed_as_untrusted_data...`） | PASS |
| `/remember` 路由正确 | `mindspace_integration::r3_typed_user_note_edit_restore_read_remember_and_attention_roundtrip`（Inbox）；`mindspace_r5_final_routing`（fail-closed 不写 Legacy；正常写 Inbox）；CLI gate test | PASS |
| Worker 恢复不会写错后端 | 代码审计 `recover_memory_captures`：MindSpace enabled 时只运行 MindSpace recovery，不跑 Legacy recovery；`mindspace_fail_closed` 调用 recovery 后无 Legacy 目录/模型请求；`mindspace_integration::restart_recovery_*` 验证 MindSpace 恢复 | PASS（代码+测试） |
| 活跃 Lease / Intent 阻止危险切换 | `mindspace::cutover` 单测（active lease、prepared commit intent 阻断 ToMindSpace；pending tombstone/adoption/visual/import 阻断）；`cutover_preflight_apply_status_and_rollback_preserve_both_backends` CLI；真实 Desktop 阻断展示 | PASS |
| 回滚不删除任一后端数据 | `cutover` 单测（Legacy sentinel、Vault/state 保留）；CLI cutover 测试；真实 Desktop R51 rollback/re-apply（配置逐字节验证、Legacy sentinel 保留、MindSpace Vault 保留） | PASS |
| 旧 Memory 内容不迁移、不删除 | 同上；Legacy `memory/` 与 MindSpace Vault 独立；`cutover` preflight warnings；真实 Desktop R51 证据 | PASS |
| 切换不改变现有安装配置 | `cutover` 只改 `[mindspace].enabled`，保留注释/`[memory]`/其他表；单测 `# user comment` + `rollout="active"`；默认 `enabled=false` 不变 | PASS |

## 切换 / 回滚实现约束复核

- `cutover_preflight` 只读：校验 config 可解析、`[mindspace]` 路径合法、state/schema/index ready、无 pending commit intent/tombstone/adoption/visual/import、无 active scope lease；不创建 Vault/state。
- `cutover_apply`/`rollback_apply` 复用 `provider_config::update_at`（文件锁 + TOML 解析验证 + 原子替换）；写后复读验证；幂等 `already_applied`/`already_legacy`；journal 无正文；失败不半写。
- Rollback 在 state 退化/不可读时仍允许仅切配置并保留 MindSpace 数据、显示 warning；当 state 可读且存在 active lease/pending commit intent 时阻断。
- MindSpace `enabled=true` fail-closed 时 R5 Final 新 gate 确保 `/remember`/Legacy 管理命令不会静默改走 Legacy。

## 证据

- `evidence/gates/test-app-mindspace.log`：`mindspace_switch`、`mindspace_disabled`、`mindspace_fail_closed`、`mindspace_r5_final_routing`、`mindspace_integration`、`mindspace_r51_maintenance`、`memory_disabled_integration` 等。
- `evidence/gates/test-cli.log`：`cutover_preflight_apply_status_and_rollback_preserve_both_backends`、`legacy_memory_writes_fail_closed_when_mindspace_is_enabled`。
- `evidence/desktop-real/r51-real-evidence.json`：真实 Electron 切启/回滚/再启用/reload 持久化。
- `evidence/desktop-r3/`、`desktop-r4/`、`desktop-r41/`：切换后真实 Capture/Dream/Organizer/Recall/Commit/版本恢复/视觉管线，作业 `legacy_memory_files=0`。
- 历史继承：`docs/dev/mindspace-r5/legacy-memory-cutover.md`、`docs/dev/mindspace-r5-1/memory-cutover-validation.md`。

## 未验证 / 边界

- Windows/Linux 路由与文件锁互斥未实测。
- Desktop 首次零 CLI 初始化仍需 `leveler mindspace init`/TOML 配置（既有缺口）。
- 真实多日切换/长时 Worker 竞争未测（Phase 6 暂缓）；单进程 Capture 重入已回归，跨进程并发仍由 scope lease/durable queue 约束。
- 回滚不合并两后端数据（设计边界）：MindSpace 期间产生的知识不会出现在 Legacy Memory。