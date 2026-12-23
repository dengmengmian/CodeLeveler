# 多实例与生命周期

## 机制

- `HostRuntime` 维护 `instances: env_id -> Arc<Instance>`；每环境 `start_locks` single-flight；同一 scope 并发首次调用只创建一个实例/进程。
- Instance 记录 `owner`、`closed`、`live`（backend/tabs/active/locks/disconnected/capabilities）。
- Instance 崩溃只标记/释放该实例；其它 scope/环境继续；重启使用 generation epoch 使旧 Ref 失效。
- `shutdown` 并发关闭所有自有 backend 并 reap 进程组，再清理 ephemeral/temporary 数据；legacy/persistent 数据保留。

## 真实证据

| 场景 | 测试/证据 | 结果 |
| --- | --- | --- |
| 默认每 Session ephemeral + 同 Session 复用 | `r3b_default_ephemeral_is_per_session_and_reuses_within_session` | PASS |
| 父子/兄弟 scope 独立页面 | `r3b_parent_child_and_sibling_scopes_do_not_share_pages` | PASS |
| 并发首次调用 single-flight | `r3b_concurrent_first_calls_create_one_instance_per_scope` | PASS |
| 持久环境独占 / 子 Agent 拒绝 | `r3b_persistent_environment_is_exclusive_and_child_cannot_select_it` | PASS |
| 实例崩溃隔离 + 旧 Ref 失效 | `r3b_crash_is_isolated_and_restart_invalidates_old_refs` | PASS |
| 不使用 Browser 零进程/零 Profile | `r3b_unused_session_creates_no_profile_or_process` | PASS |
| Server 两 Session 并发隔离 | R38 真实 Provider | PASS（2 实例，2 main pid，who Cookie 分离，0 残留） |
| 真实 Provider 多环境 | P03（2 Profile 实例）、P20（长任务单实例复用） | PASS |

`evidence/real-browser/r3b-r3d.log` 中 6/6 通过；性能测试单实例 8–9 进程、2 实例 19 进程、3 实例 27 进程，无残留。
