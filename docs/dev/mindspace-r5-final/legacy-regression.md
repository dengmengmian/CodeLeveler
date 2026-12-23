# R5 Final Legacy Memory / 兼容回归

## 结论

Legacy Memory 作为独立后端保留：默认 `[mindspace].enabled=false` 行为不变，off rollout 显式 `/remember` 契约保留，Legacy→MindSpace→Legacy 路由互斥、无双写/回填；本轮新增的 MindSpace 路由 gate 确保 MindSpace enabled（含 fail-closed）时不会误写 Legacy。Coding Agent 核心与 Runtime 未改，相关回归通过。

## 默认配置与 Legacy 契约

| 检查 | 验证 | 结果 |
| --- | --- | --- |
| 默认 MindSpace disabled 不创建 Vault/state，Legacy 按 rollout 工作 | `mindspace_disabled::default_disabled_mindspace_keeps_legacy_memory_and_creates_no_state` | PASS |
| `[memory].rollout="off"` 不捕获/不注入/不创建 memory store | `memory_disabled_integration::an_off_rollout_does_not_touch_prompt_store_or_automatic_work` | PASS |
| off 显式 `/remember` 仍持久化全局笔记（既有契约） | `memory_disabled_integration::explicit_remember_is_the_one_write_that_survives_an_off_rollout`；本轮 MindSpace enabled 时不适用（见下） | PASS |
| session toggle 不能把 off 提升为 enabled | `memory_disabled_integration::an_off_rollout_cannot_be_promoted_by_the_session_toggle` | PASS |
| MindSpace enabled fail-closed 不回退 Legacy | `mindspace_fail_closed::enabled_without_initialized_space_fails_closed_without_legacy_fallback`；`mindspace_r5_final_routing` | PASS |
| MindSpace enabled 时 `/remember`、Dream/Flush/Toggle/Forget/Read 不触碰 Legacy | `mindspace_r5_final_routing`（QueryMemory rollout=mindspace、sentinel 字节保持不变、mock provider 0 请求）；CLI `legacy_memory_writes_fail_closed_when_mindspace_is_enabled` | PASS |
| Legacy turn 不写 MindSpace；MindSpace turn 不双写 Legacy；回切 Legacy 不回填 | `mindspace_switch::backend_switch_never_dual_writes_or_backfills_the_other_backend` | PASS |
| Cutover/rollback 保留 Legacy 与 MindSpace 数据 | `mindspace::cutover` 单测、CLI cutover 测试、真实 Desktop R51（Legacy sentinel 保留、配置哈希/注释/`[memory]` 保留、reload 持久化） | PASS |
| 不改变用户现有安装配置 | 默认 `GlobalMindspace.enabled=false` 未改；cutover 仅改 `[mindspace].enabled`；未替换 `/opt/homebrew/bin/leveler`；未触碰用户 `~/.leveler` 数据 | PASS |

## Coding Agent / 通用 Runtime 回归

| 检查 | 结果 | 证据 |
| --- | --- | --- |
| Coding Agent lib 测试 | 788 PASS | `evidence/gates/test-coding-agent.log` |
| Workspace `--all-targets --all-features` check | PASS（0 warnings） | `evidence/gates/workspace-check.log` |
| Affected clippy `-D warnings` | PASS（7 crates/models，0 warnings） | `evidence/gates/clippy.log` |
| Architecture gate | PASS（50 packages / 64 rules / 0 ratchet） | `evidence/gates/arch.log` |
| Client Protocol tests | 177 PASS | `evidence/gates/test-client-protocol.log` |
| Schema export | 3/3 PASS | `evidence/gates/schema-check.log` |
| Runtime/Storage tests | 287 PASS | `evidence/gates/test-storage.log` |
| TUI full | 3233 PASS，0 failed（44 ignored） | `evidence/gates/test-tui.log` |
| Desktop unit / lint / typecheck / build | 422 PASS / PASS / PASS / PASS | `evidence/gates/desktop-*.log` |

## Legacy 回归范围之外 / 未测

- Windows/Linux Legacy Memory 行为、跨平台路径/文件锁未测。
- Legacy 完整 24h/多日运行未测（Phase 6 暂缓）。
- CLI `leveler memory status/show` 仍投影 Legacy 只读诊断信息（不参与 Runtime 注入）；写命令 `remember/forget` 在 MindSpace enabled 时已 fail-closed。
- Legacy 原有自动 capture worker 的同类丢失唤醒竞争未在本轮改动范围（仅修复 MindSpace Capture worker；Legacy 代码未修改，行为与 R5.1 一致）。