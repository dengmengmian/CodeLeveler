# Cutover / Rollback 验证

## 预检（阻断项）

| 检查 | 证据测试 |
| --- | --- |
| MindSpace 未初始化 / state 不可打开 / Space 不可解析 | `cutover_preflight` 单测阻断逻辑；CLI 流程测试 init 后索引缺失被阻断 |
| Index 未 ready（缺失或损坏） | `cutover_preflight_requires_ready_index_and_applies_atomically`（初始无 index 阻断，reconcile 后通过） |
| 活动 Scope lease（可能正在 Commit/Import/Forget/Reconcile/Dream） | `cutover_preflight_blocks_active_leases_and_unfinished_intents` |
| 未完成 Commit Intent（prepared/exchanged/critical） | 同上 |
| 持久 pending tombstones / pending adoptions / in-flight Visual / 未完成 Asset import | 实现于 preflight（`inspect_mindspace`），报告字段+阻断 |
| 全局 config 非法 TOML | `invalid_config_blocks_cutover_without_editing_the_file`（文件保持字节不变） |
| 回滚时 state 中活动 lease/未完成 intent | 同 preflight 逻辑阻断；state 损坏时允许仅切配置并警告 |

## Apply / Rollback

- 原子配置切换使用 `provider_config::update_at`（锁 + TOML 验证 + 原子替换），保留注释与 `[memory]`/其它表；journal 写入 `<state>/cutover/` 无正文。
- `mindspace_cutover::tests`：4/4 PASS（preflight/index、active lease+intent、非法 config、already legacy 幂等）。
- `leveler-cli/tests/mindspace_r5_commands.rs::cutover_preflight_apply_status_and_rollback_preserve_both_backends` PASS：
  - index 缺失 preflight 非 0；reconcile 后 preflight ok；
  - apply → `applied`，config 保留注释、`enabled=true`，status backend=mindspace；重复 apply `already_applied`；
  - rollback → `rolled_back`，Legacy memory sentinel 内容保留、MindSpace state 保留、journal 2 份、status=legacy_memory。

## 路由一致性 / 无双写

- `leveler-app/tests/mindspace_switch.rs::backend_switch_never_dual_writes_or_backfills_the_other_backend`：Legacy 轮次 → MindSpace 轮次 → Legacy 轮次，各后端只写自己；不交叉回填；MindSpace observation 数保持 1；Legacy notes 不含 MindSpace 事实。
- 既有 `mindspace_disabled` / `mindspace_fail_closed` 关闭与不可用 Fail Closed 不回退 Legacy。
- 真实 Provider 产品场景追加实测 rollback → re-apply（见 `real-provider-acceptance.md`）。

## 边界与未覆盖

- CLI 预检读取持久状态与 scope lease；无法在不连接运行时的情况下枚举同机内存中正在执行的对话 Turn。操作提示要求关闭活跃会话/Worker，且任何已开始的 Commit/Import/Forget 会持 lease 被预检阻断；运行中进程通过既有配置热加载/重启生效，不静默改变进行中 Turn 的后端。
- 回滚不迁移/合并 MindSpace 期间新增知识到 Legacy；两后端数据各自保留，UI/CLI 警告明确。
- 未实现 Desktop 图形化 cutover 面板；能力经 CLI 提供（见 product surface 说明）。
