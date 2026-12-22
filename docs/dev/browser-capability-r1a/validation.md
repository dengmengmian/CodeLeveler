# R1-A 验证记录

## 测试/门禁

| 检查 | 命令/方式 | 结果 |
| --- | --- | --- |
| 目标单测 | `env -u NODE_OPTIONS cargo test -p leveler-browser --lib` | 56 passed, 0 failed |
| 选择集成测试 | `cargo test -p leveler-browser --test selection` | 6 passed, 0 failed |
| 真实浏览器验收（显式 opt-in） | `LEVELER_BROWSER_ACCEPTANCE=chromium PATH=<CFT wrapper> cargo test -p leveler-browser --test acceptance -- --ignored --test-threads=1` | 12 passed, 0 failed, 1 filtered（纯 helper 未 ignore） |
| 默认浏览器测试 | `cargo test -p leveler-browser` | 56 lib + 6 selection + 1 helper passed；12 真实测试 ignored（不假绿） |
| Tools | `cargo test -p leveler-tools --lib` | 472 passed, 0 failed, 3 ignored |
| App | `cargo test -p leveler-app --lib` | 781 passed, 0 failed, 2 ignored |
| Workspace tests | `cargo test --workspace --all-features --locked --exclude leveler-execution --exclude leveler-tools --exclude leveler-agent --exclude leveler-app --exclude leveler-cli` | PASS |
| Workspace check | `cargo check --workspace --all-features --locked` | PASS |
| Workspace clippy | `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` | PASS |
| fmt | `cargo fmt --all -- --check` | PASS |
| 架构边界 | `./dev arch` | PASS（packages 49, rules 62, ratchet 0） |
| Desktop 语法 | `node --check products/codeleveler/desktop/src/renderer.mjs` | PASS（真实 Desktop UI 在 R1-B 验证） |
| 候选身份 | `target/release/leveler -V` / SHA-256 | `1.0.30 (27fca3fb5313)` / `96c19e6f...e7ac` |

## 负向测试覆盖（提示词 7.2）

| 负向项 | 覆盖证据 |
| --- | --- |
| 缺失浏览器 | selection `configured_absent_product_is_an_error_not_another_browser`；`nothing_configured...`；真实 E 启动失败任务 |
| 非可执行文件 | discover 单测 + selection PATH fixture；settings 投影测试 unavailable |
| 失效 wrapper | discover/acceptance fixture 悬空 symlink 拒绝；真实 E broken wrapper 错误含路径/exit 127/stderr |
| 仅打印版本程序 | `r1a_version_only_program_fails_fast_and_is_not_verified` |
| 立即退出程序 | `r1a_failed_launch_returns_fast_with_exit_reason`（exit 7） |
| 启动握手失败 | `r1a_handshake_failure_reaps_the_owned_process`（无效 DevTools endpoint） |
| 启动期间取消 | `r1a_cancelled_launch_reaps_process_tree_and_preserves_unrelated`；WebDriver 对应测试 |
| 启动超时 | `r1a_launch_timeout_is_distinct_and_reap_is_idempotent`（150ms 测试超时） |
| 启动失败后代残留 | `r1a_failed_launch_reaps_descendants` + driver 取消/退出 fixture |
| 无关进程存活 | CDP/WebDriver 取消测试中的 unrelated sleep 仍存活；真实 acceptance `Decoy` |
| 敏感环境变量继承 | `child_environment_is_allowlisted_not_blacklisted` + CDP/WebDriver 随机标记测试 |
| CDP 断线 | `r1a_cdp_timeout_and_disconnect_release_all_waiters`；真实验收强杀 Chrome → Disconnected |
| 取消后 pending 释放/迟到响应 | `r1a_dropped_cdp_call_removes_pending_entry_and_late_reply_is_ignored` |
| 重复关闭 | `shutdown_is_idempotent_and_clears_live_state`；`r1a_launch_timeout...` reap 两次；CDP/Driver reap atomic |
| 过期 Ref | session `a_ref_from_a_superseded_snapshot_is_stale...`；真实 acceptance b3 |
| 不同 Session 共享冲突 | `product_switch_refuses_when_another_session_owns_tabs`；`another_sessions_tab_is_refused` |
| Full/Auto/Restricted 差异 | tools `full_mode_bypasses_metadata_guard_while_auto_still_refuses_it`；`full_mode_with_explicit_network_denial...`；`direct_browser_calls_refuse_scoped_network...`；`approved_restricted_inspect...` |
| 批准动作/未批准边界 | `approval_evidence_never_unlocks_full_browser_authority`（ApprovedOnce/SessionGrant/ApprovedAlways/Rule）；`approval_level_authority_cannot_access_foreign_tabs_or_metadata` |

## 未验证/限制（不得写成 PASS）

- Safari 真实启动/隔离窗口：NOT_TESTED（未触碰用户 Safari 设置）。
- Windows/Linux 实机：DEFERRED（编译/条件代码/单测通过；无实机运行证据）。
- CUA vendor 内部环境/现有 profile：未修改 vendor；按提示词只记录。
- TUI/Server/Desktop 全流程真实浏览器退出：CLI headless 与库路径真实验证；TUI/Server 共享 shutdown 路径经代码检查，未在本阶段做全链路真实浏览器运行。
- metadata 页面自身 fetch/subresource 不是网络出口边界；详见 `evidence/metadata-negative.txt`。
- headless chat `--resume` 的 capability 激活恢复观察项详见 `real-provider.md`，不冒充 F 已通过同一 Session 恢复。