# Session 隔离与选择

## 隔离模型

- top-level Agent Session 的 browser scope = `session_id`；子 Agent = `session_id:agent:<agent_id>`（`Executor::with_agent_id` 设置 `ToolContext.browser_scope`）。
- 每个 scope 首次 browser 操作懒分配独立 ephemeral environment（`tmp_<hash>`）、独立 Instance、独立 Profile 目录与进程；未使用 browser 的 Session 0 进程、0 profile。
- 同 scope 跨轮复用同一 Instance/Tab/Ref；新 scope 不继承父 scope 的 active tab、持久环境选择或 Profile 授权。
- 子 Agent 结束由 `ScopeCleanup` 回调调用 `close_session` 释放实例与临时数据；父/兄弟实例保持存活。
- 删除 Session（`Application::delete_session_storage`）调用 `close_session`，不留浏览器。

## 环境选择持久化与重校验

- 选择写入 `<home>/state/browser/session-environments/<fnv128>.json`：`"temporary"` 或 profile id。
- 恢复同 Session 时按当前配置重新校验：环境存在、当前授权（子 Agent 不可选非 ephemeral）、绑定/候选/版本兼容、Profile 占用。
- 保存环境被删除/不可用时明确返回 `no longer available`，**不静默切换**到另一个已登录环境；显式重新选择才更新选择文件。

## 证据

- `r3b_default_ephemeral_is_per_session_and_reuses_within_session`、`r3b_parent_child_and_sibling_scopes_do_not_share_pages`、`r3b_unused_session_creates_no_profile_or_process`（`evidence/real-browser/r3b-r3d.log`）。
- `r3d_session_environment_selection_persists_and_is_revalidated`：进程 1 选 A 并登录 → 子 scope 使用独立 Ephemeral → 进程 2 恢复选择 A 且登录态保留 → 进程 3 移除 A 后明确失败不落 B → 显式切 B → 进程 4 恢复 B。
- Server 两 Session 并发登录 A/B（R38）：两个 ephemeral 实例、服务端 `/who` Cookie 严格分离，`acctA`/`acctB` 不互串（`evidence/provider/R38.json`）。
- 真实 Provider P06/P07/P09/P20 使用持久环境与双账号验证隔离（见 [real-provider.md](real-provider.md)）。
