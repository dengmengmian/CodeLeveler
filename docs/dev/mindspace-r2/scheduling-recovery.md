# Scheduling & Recovery

## 1. 触发面

| 触发 | 实现 | 说明 |
| --- | --- | --- |
| Turn settle | `memory_after_turn` → `MindSpaceRuntime::after_turn` | 所有顶层 turn 入口（chat、resume、goal continuation）共用同一 post-turn hook；只捕获当前 process settled turn |
| 自动 Capture worker | 每 Session 单 worker slot（CancellationToken map） | 复用 CaptureStore claim lease（5 min，3 attempts）；同 Session 不并发双 worker；取消释放 lease 不消耗失败预算 |
| 自动 Dream | Capture produced 后按 `dream_min_pending`/24h age 触发；`ConsolidationStore::on_capture_completed` + 6h worker lease | 进程内单 dream slot；失败 `fail_retryable` 释放给下次触发 |
| 约 3 分钟空闲 | 后台 ticker（`idle_secs` 默认 180，测试配 1s；tick ≈ idle/3）检查最后活动时间与 pending | 不打断运行中 Turn；只读 inbox 文件作为 session hint，不创建虚假 Session |
| Daily / Weekly | `run_mindspace_schedule_tick(now)` 读取/写入 `state.meta` 的 `schedule_daily_at.<space>` / `schedule_weekly_at.<space>` | 首次初始化时间基线不立即执行；到期运行 `service.reconcile()` 并更新标记、写 audit；后续同时间点幂等不重复；到期时若 pending 触发 Dream |
| 重启补偿 | `recover_memory_captures`（各 CLI/server 启动入口已调用）→ `MindSpaceRuntime::recover` | 导入 inbox pending 文件；扫描 `CaptureStore::sessions_with_claimable_jobs` 恢复 Capture worker；检测 `ConsolidationStore::has_pending_external_plan` 或 inbox 文件并启动自动 Dream（durable plan 走无模型恢复） |
| 取消/关闭 | `Application::drop` 与 `InteractiveRuntime` shutdown 调用 `cancel_workers` / `shutdown_workers` | 取消 Capture/Dream/Scheduler token 并等待 slot（5s 上限）；持久租约由过期/存活判定回收 |

## 2. 租约与 fencing

- Capture：复用 `CaptureStore` SQLite transaction claim/owner/attempt/expires；MindSpace 使用独立 `state_path/capture/<space>/memory_state.sqlite`，不与 legacy 混用。
- Dream：复用 `ConsolidationStore` 单写者 claim/generation/owner/expires + `persist_external_plan` plan_hash；`fail_retryable` 释放锁并保留已持久化 plan_hash 供回收。
- Commit：R1 `KnowledgeCommitAuthority` 使用 StateStore `scope_leases` generation fencing + intent/exchange 恢复；R2 未引入第二套锁。
- 跨进程 Concurrent capture/dream：先占 SQLite claim；进程崩溃后由 lease 过期与 owner 存活判定回收（R1/leveler-memory 既有测试）。

## 3. 验证证据

| 测试 | 覆盖 |
| --- | --- |
| `mindspace_scheduler::idle_scheduler_triggers_dream_below_count_threshold` | `dream_min_pending=99` 时 capture 后未达阈值无 Proposal；空闲 ticker 约 1s 后自动 Dream 产出 Proposal |
| `mindspace_scheduler::daily_and_weekly_maintenance_are_persisted_and_idempotent` | 旧 meta 标记触发 daily/weekly、reconcile、更新 meta；同 now 二次调用不重复 |
| `mindspace_integration::restart_recovery_imports_committed_capture_and_dreams_durable_inbox` | commit 后/import 前“崩溃”，`recover_memory_captures` 导入 Observation、触发 Dream、归档 inbox |
| `restart_recovery_resumes_persisted_external_plan_without_model_call` | 持久外部计划 + 模拟 crash 释放锁；restart 后无 provider 请求恢复 Proposal，Observation `proposed`，可提交 |
| `dream_provider_failure_keeps_observation_retryable_and_creates_no_fake_proposal` | Dream Provider 503：turn 已完成、无假 Proposal、Observation 与 inbox 文件保留 |
| `leveler-memory` / R1 proposal | 外部计划幂等/归档/冲突、租约回收与 intent 崩溃恢复 |

## 4. 未单独验收

- 真实 Goal 模式多窗口运行在 R2 测试中未单独脚本化验证；但 `resume_in_session_continuation` 等 Goal 窗口返回路径共用 `memory_after_turn`（源文件 hook 已核对）。R3 UI 调度提示与跨多周期重启（多个 daily/weekly 跳过）仍未做真实时间/PTY 长跑。
- Task/Goal 主动取消时，已提交 Capture 的 turn 结果由现有 session 结算逻辑保留；未做额外 Goal 断点测试。
