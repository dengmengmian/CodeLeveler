# Approval Center & Low-Risk Auto-Commit

## 1. 审批中心（Desktop / TUI / CLI）

- Desktop「审批中心」过滤器：待确认、已批准待应用、已应用、已拒绝、已暂缓、冲突、全部。
- 详情展示：状态/风险/类型/目标文件与节点/来源 actor/session/model/operation id/时间/内容哈希；决定与提交信息；目标预览（基线/当前 Vault/候选版本）、确定性行 Diff（有界/可截断标注）；原始 Observation 证据与 Source/可信等级；关联 Attention 事项；审批与提交历史事件。
- 动作：Pending → 批准/拒绝/暂缓；Approved → 提交应用；Deferred → 恢复/拒绝；Conflicted → 放弃建议（拒绝）/保留人工版本/基于最新内容重新创建受控提案（异步重评）；Applied 仅展示结果。
- 所有动作带 `expected_content_hash`；客户端用 `query_id` 关联结果事件；动作超时只显示 unknown/未确认并刷新权威状态，不自动重放。

## 2. 状态与真实结果

- Proposal 状态：`Pending / Approved / Applied / Rejected / Deferred / Conflicted`；提交结果 `applied / already_applied / conflicted / failed` 等。
- Approved 与 Applied 明确区分；Conflicted 不覆盖 Vault；`already_applied` 幂等返回成功状态；客户端失败/拒绝显示真实错误。
- 修复：Applied/Rejected 的提案详情不再把 apply-time 目标存在性检查误显示为 `conflict_reason`（原现象：`状态: applied` 同时显示 `冲突: node ... already exists`）。`projection.rs` 按状态抑制该派生冲突原因，并新增集成测试断言。

## 3. 低风险自动提交策略（`low_auto`）

- 每 Space meta：`setting.auto_commit_low_auto.{space_id}`，默认 **false**；用户显式设置开关并写审计（`low_auto_commit_enabled/disabled`）。
- 资格由权威层确定性判断：`risk == LowAuto`、`kind == CreateNode`、`state == Approved`、来源 organizer、策略决定 `AutoApprove`、无 base revision/hash、canonical Inbox 直接子路径、有效 Markdown 路径。
- 执行通过 `commit_proposal`，每次写入审计/事件/历史（`auto_commit_applied/conflicted/failed` 与 proposal event `auto_committed`）；失败不伪造成功，保留可手动处理状态。
- 人工知识覆盖、更新现有笔记与关系修改永不自动提交；默认关闭时所有提案保持 Approved 待手动提交。
- Desktop 设置页显示策略状态/历史并需确认切换；CLI `mindspace auto-commit --mode on|off` 提供同一权威入口。

## 4. 验证

- `capabilities/leveler-mindspace/tests/proposal_commit.rs`：批准/提交幂等、并发单决定、CAS、冲突不覆盖、intent 恢复（通过全套 `cargo test -p leveler-mindspace`）。
- `r3_low_risk_auto_commit_is_opt_in_and_applies_only_eligible_inbox_creates`：默认关闭→开启应用既有 Approved→第二次 Dream 自动应用→历史记录；并验证 Applied 详情无冲突误报。
- `r3_conflicted_proposal_can_be_reassessed_into_controlled_new_proposal`：冲突提案不覆盖人工文件，重评产生新 Pending 更新提案并拒绝旧冲突提案。
- Desktop fixture/attention：审批中心证据/Diff、Conflict 动作可见、提交冲突不覆盖人工版本、保留人工版本、重载后冲突状态保持。
- 真实 Desktop（DeepSeek）：真实 Organizer 提案在 Desktop 审批中心显示证据/可信等级/目标 Diff；Pending 手动批准并提交后 Vault 文件真实存在（中英文两份）。
- TUI PTY：Pending 提案在真实 PTY 中批准→提交→`状态: applied`→列出新笔记并预览正文。
