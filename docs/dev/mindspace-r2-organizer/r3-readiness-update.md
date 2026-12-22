# R3 Readiness Update (R2+)

状态：R3 仍未实现（不宣称 R3 验收）；R2+ 增加的可复用接口/诊断如下，供后续
TUI `/memory` MindSpace 模式、Desktop「知识空间」与 typed protocol/events 使用。

## 1. 新增可复用能力

| 接口 | 位置 | R3 用法 |
| --- | --- | --- |
| `Language::resolve` / `Application::knowledge_output_language()` | `leveler-app/src/language.rs` / `mindspace/mod.rs` | 设置页预览当前输出语言；任务快照语义与 UI locale 一致 |
| `knowledge_route_detail()` 新增 `output_language`、`vault_layout` | `mindspace/mod.rs` | 状态页展示当前后端、Space、布局（english/legacy_zh）与输出语言 |
| `plan_summary` / activity `last_plan_decisions` | `dream.rs` / `mindspace/mod.rs` | 展示 no_op/defer/conflict/update/create/relation 计数与冲突节点 id；非模态活动提示 |
| `MindSpaceService::layout()`、`StatusReport.layout`、`mindspace status` | `service.rs` / CLI | 显示 current canonical 布局 |
| `leveler mindspace migrate-layout [--apply] [--json]` | CLI | 用户显式布局迁移入口；R3 设置/状态页可显示 dry-run 计划与冲突 |
| `Application::start_mindspace_watcher()` / `stop_mindspace_watcher()` / `mindspace_watcher_json()` | `mindspace/mod.rs` | 宿主/状态页展示 watcher running、reconciles、self-writes ignored、错误 |
| `organizer::RawOrganizerPlan` / `Tool schema` 版本资产 | `prompts/mindspace/*` | typed command/API 后续复用决策枚举/字段契约；不要复制第二套校验 |
| 124 样本语料 + 确定性/真实 A/B 评估工具 | `organizer_eval.rs` / fixtures | R3/R4 回归基准，不进入客户端运行路径 |

## 2. R3 仍需补齐（未实现）

1. `leveler-client-protocol` typed MindSpace 命令/事件（列表、详情、diff、approve/reject/
   defer/resume/commit、用户直接笔记/创建/编辑、space 选择、layout 迁移、activity/watcher
   状态）；命令带 request id/expected_content_hash/session+Space 归属；事件带 settled 结果。
2. TUI `/memory` MindSpace 模式与 Desktop 一级「知识空间」页面：列表/详情/diff/Source
   证据等级/冲突与待审批队列/非模态计数；客户端只投影宿主事实、不直接开 SQLite/Vault。
3. 权限：按真实 principal/Space owner 校验；跨 Space 列表隔离；过期详情审批返回冲突/拒绝。
4. 超时/断线/重连：动作超时显示 unknown/待确认，不盲重放；重复操作幂等；连接恢复重新 query。
5. 用户直接创建/编辑笔记：走 typed command -> KnowledgeCommitAuthority（user principal，
   无需 Proposal 审批），保留 Revision/冲突保护；不能在客户端直接写文件绕开 Authority。
6. 通知/模态：运行中 Turn/Goal 不打断；使用有界 activity/非阻塞提示。

## 3. 继承约束

- 默认 `[mindspace].enabled=false` 与单后端路由继续保留；R3 UI 不自行决定后端。
- `MindSpaceVaultPolicy` / `MemoryAccess` 写拒绝必须随工具上下文保留；新工具不得绕 Commit Authority。
- 新写路径继续保持 canonical 布局与语言快照语义；展示文本使用现有 i18n（不要引入第二套 MindSpace 本地化）。
- 迁移前必须 dry-run/冲突展示；`--apply` 需要明确用户操作；混合布局需先人工解决。
