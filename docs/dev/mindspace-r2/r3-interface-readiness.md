# R3 Interface Readiness

状态：R2 提供可复用的宿主/CLI 能力；R3 的 TUI `/memory` MindSpace 模式、Desktop「知识空间」页面与 typed protocol/events 尚未实现（不在 R2 范围），因此 `R3_READINESS = READY_FOR_UI_INTEGRATION`（接口就绪，非 UI 验收）。

## 1. 已可直接复用的 R2 接口

| 接口 | 位置 | R3 用法 |
| --- | --- | --- |
| `Application::knowledge_backend()` / `knowledge_route_detail()` | `products/codeleveler/leveler-app/src/mindspace/mod.rs` | 状态页/提示展示当前唯一后端（legacy/mindspace/disabled）、reason、space_id |
| `Application::mindspace_activity_json(session)` | 同上 | 非模态展示 capture/dream active、last_error、last_captured_range、last_dream_at、last_proposal_ids |
| `Application::run_mindspace_schedule_tick(now)` | 同上 | 宿主/调试驱动 idle/daily/weekly 调度，不绕权限与租约 |
| `MindSpaceService::recall` | `capabilities/leveler-mindspace/src/service.rs` | 只读有界查询；UI 预览/模型上下文共用 |
| `StateStore::list_proposals/list_proposal_events/list_observations` | `capabilities/leveler-mindspace/src/state.rs` | 列表/详情/历史/观测投影数据源 |
| `proposal::decide_proposal` / `MindSpaceService::commit_proposal` | `proposal.rs` / `service.rs` | 批准/拒绝/暂缓/恢复/提交的唯一状态机入口；content_hash 绑定 |
| CLI `leveler mindspace proposals ...` / `observations ...` | `products/codeleveler/leveler-cli/src/mindspace_cmd.rs` | R3 之前本地操作参考与验收脚本；未来可替代为 typed client commands |
| `MindSpaceVaultPolicy` | `products/codeleveler/leveler-app/src/mindspace/access.rs` | 保持模型文件工具不能绕过 Commit Authority；R3 用户直接编辑走宿主/外部编辑 reconcile |

## 2. R3 必须补齐（尚未实现，禁止 R2 宣称）

1. `leveler-client-protocol` 中 MindSpace typed 命令/事件（列表、详情、diff、approve/reject/defer/resume/commit、用户编辑/创建笔记、space 选择、activity）；每个命令需带 `expected_content_hash`/request id/session 归属，事件需有 settled 结果与可关联 id。
2. TUI `/memory` 的 MindSpace 模式与 Desktop 一级「知识空间」入口：列表/详情/diff/来源证据等级展示、非模态计数/审批队列；不可用独立客户端状态机或直接打开 SQLite/Vault。
3. 权限：R3 调用必须按真实 principal/Space owner 校验；不得靠客户端名称/描述文本；跨 Space 列表必须隔离；过期详情审批必须返回冲突/拒绝而不是显示已批准。
4. 超时/断线/重连：action 超时只能显示 `unknown`/待确认，不可自动声称成功或盲重发；重复点击/重复事件幂等；连接恢复重新 query。
5. 用户直接笔记/编辑：走 typed command → Commit Authority（user principal，无需 Proposal 审批），仍保留 Revision 与冲突保护；当前 R2 仅支持 Obsidian/外部文件编辑经 reconcile 以及 CLI 提案，不提供 MindSpace `/remember` 直写命令。
6. 通知与模态：运行中 Turn/Goal 不被打断，无模态弹窗；只在安全边界展示有界 activity / 非阻塞提示。

## 3. 建议 R3 继承的约束

- R2 的 `MindSpaceSettings` 开关与 `KnowledgeBackend` 路由保留默认 disabled；R3 UI 只投影 `knowledge_route_detail` 的事实，不在客户端自行决定路由。
- R2 的 `MindSpaceVaultPolicy` 与 `MindSpaceVaultPolicy` 写拒绝必须随工具上下文保留；R3 不能通过新工具绕开 Commit Authority。
- R2 的 `dream_min_pending`/`idle_secs`/`recall_*` 配置可作为 R3 设置页只读/可写配置，仍由 ConfigManager 生效于下一 generation。
- R2 的测试辅助临时 HOME/Vault/state 模式可直接用于 R3 临时环境 E2E。
