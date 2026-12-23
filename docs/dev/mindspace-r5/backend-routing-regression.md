# Backend Routing Regression

| 行为 | 既有/新增测试 | 结果 |
| --- | --- | --- |
| MindSpace disabled 时 legacy memory 仍按其 rollout 工作；disabled/off 不创建 Vault/state | `mindspace_disabled`, `mindspace_fail_closed`, `memory_disabled_integration`, CLI `status_is_disabled_by_default_and_creates_nothing` | PASS（见 app/CLI 日志） |
| MindSpace 启用但 state/index/space 不可用 → disabled Fail Closed，不静默回退 Legacy | `mindspace_fail_closed` + `KnowledgeRoute` reason；`cutover_preflight` 阻断 | PASS |
| 切换 Legacy→MindSpace→Legacy 无双写、无回填、无重复注入 | `mindspace_switch::backend_switch_never_dual_writes_or_backfills_the_other_backend` | PASS |
| `/remember`/直接笔记写入路径遵守当前后端 | `r3_direct_and_attention`（Commit Authority）与 `mindspace_switch` | PASS |
| Cutover CLI 幂等、原子、保留配置与两后端数据 | `mindspace_cutover` 4 tests + `mindspace_r5_commands::cutover_*` | PASS |
| 真实产品：真实 Provider daemon → 回滚 → 再次 cutover | `mindspace_real_product`（R5 追加段） | 见 `real-provider-acceptance.md` |
| 不改变安装默认值 | 代码仅读写用户显式 config `[mindspace].enabled`，默认仍 `false`；`GlobalMindspace` 未改默认 | PASS |

**未覆盖**：Windows/Linux 运行时路由回归；Desktop 图形化切换入口（未新增）；多用户/组织 Space 路由（后续 R6 架构）。
