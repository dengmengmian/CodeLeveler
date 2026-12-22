# Typed Protocol & Client Contract

状态：已实现并验证；protocol minor = **1.25**；schema 黄金文件在 `schemas/`。

## 1. 命令与事件

R3 在 `ClientCommand` 新增（wire names 为 serde snake_case）：

- 查询：`query_mind_space`、`list_mind_space_nodes`、`read_mind_space_node`、`read_mind_space_revision`、`search_mind_space`、`query_mind_space_graph`、`list_mind_space_proposals`、`read_mind_space_proposal`、`list_mind_space_issues`、`read_mind_space_issue`、`query_mind_space_health`、`preview_mind_space_layout_migration`
- 动作：`decide_mind_space_proposal`、`commit_mind_space_proposal`、`decide_mind_space_issue`、`reassess_mind_space_issue`、`reassess_mind_space_proposal`、`create_mind_space_note`、`update_mind_space_note`、`restore_mind_space_revision`、`set_mind_space_auto_commit`、`apply_mind_space_layout_migration`

所有命令都带 `session_id` 与可选/必需的 `query_id`（客户端关联 ID），目标 Space 通过可选 `space_id` 表示当前授权范围；每个查询回答事件回显同一 `query_id`：

`mind_space_loaded`、`mind_space_nodes_loaded`、`mind_space_node_loaded`、`mind_space_revision_loaded`、`mind_space_search_loaded`、`mind_space_graph_loaded`、`mind_space_proposals_loaded`、`mind_space_proposal_loaded`、`mind_space_issues_loaded`、`mind_space_issue_loaded`、`mind_space_health_loaded`、`mind_space_layout_plan_loaded`、`mind_space_action_finished`、`mind_space_issue_reassessment_finished`、`mind_space_proposal_reassessment_finished`。

## 2. 哈希/CAS、权限与形状校验

- 决定/提交/更新/恢复/布局应用都必须携带精确的 `expected_content_hash`（64 位小写 hex）或 `expected_plan_hash`；不匹配返回冲突/拒绝，不执行变更。
- 用户更新/恢复还要求 `expected_revision_id`；提案决定要求当前 revision/state 允许。
- `issue_revision` 为精确 issue 行版本（stale revision 拒绝）。
- Desktop 端 `src/security.cjs` 做 IPC 层 allowed-set + exact-key + 类型/长度/哈希/ID/分页/路径字符校验；`leveler-cli/src/desktop_bridge.rs` 再做一次 Rust 边界校验；Runtime 再做 principal/policy、Space 归属、状态机与文件系统校验。三层职责不互相替代。
- 越权/未知 Space：在 `r3.rs::open_service_for_space` 中按 binding/policy 检查；`r3_space_queries_reject_unknown_and_read_denied_spaces` 验证未知 Space 和撤回读策略均 fail-closed 且不返回列表。
- 不信任客户端名称、描述文本、模型自由文本或 Space ID 作为授权；写入仍经 Commit Authority。

## 3. 超时/未知/重连语义

- Desktop：查询/动作绑定 `query_id`；查询超时标记结果未知并刷新权威状态；动作 30s 超时只显示“结果未知”提示，要求用户确认后手动重试，**不自动重放**；`deliver` 的 uncertain 机制仍由现有桌面交付门禁管理。
- Desktop reconnect：`onConnection`/`onSessionChanged` 在连接恢复或 session 变化时重新 `query_mindspace` 与当前 tab 数据；`fixture` 验收通过真实 `SIGKILL` runtime 与 bridge 后重新查询成功。
- TUI：动作超时（20s）进入 unknown notice，禁止伪造成功；状态查询使用单飞与关联 ID；重评异步完成事件更新状态。
- 重复请求：Rust `proposal_commit`/decision 幂等与并发锁测试见 `capabilities/leveler-mindspace/tests/proposal_commit.rs`；R3 动作 handler 对已应用提交返回 `already_applied`；状态机不接受重复非法迁移。

## 4. 限制与验证

- `MINDSPACE_*` 常量约束：ID 128 字节、路径/目录 512 字节、标题 200 字符、文件名 80 字符、正文 256 KiB、reason 2000 字符、分页 1..200、搜索 1..100、图谱节点 ≤300/边 ≤600、健康发现 ≤200；客户端与宿主双向限制。
- `cargo test -p leveler-client-protocol --features schema --test schema_export` PASS；Desktop `npm run build` 校验 `gen-command-policy --check` 与语法检查通过；`security.test.mjs` 32 项通过。
