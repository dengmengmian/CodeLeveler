# Assessment & Persistent Attention

## 1. 模型

- 表：`knowledge_issues`（`space_id, dedup_key` 唯一；含 `issue_id, kind, status, reason, node_id, observation_ids, source_ids, operation_id, reassessment_operation_id, detail_json, revision, created_at, updated_at` 等）与 `knowledge_issue_events`（审计）。
- 类型：`IssueKind = Defer | Conflict`；`IssueStatus = Open | Deferred | Resolved | Ignored | Reassessing`；`IssueUserAction = Resolve | Defer | Ignore | Reopen`。
- Dream/Organizer 仅在评估为 `defer` 或 `conflict` 时调用 `record_knowledge_issue`；`no_op` 不生成 issue。重复证据按 dedup key 合并 observation/source 并可能在已解决/忽略后重开；事件与状态转换有审计记录。

## 2. 状态机与并发

- 用户动作在 `issue_revision` CAS 下执行；相同状态动作幂等，不重复写事件；`Reassessing` 期间拒绝用户状态变更。
- `begin_issue_reassessment` 复用持久 `operation_id`（幂等）；`finish_issue_reassessment`/`fail_issue_reassessment` 持久化结果和事件；启动恢复 `recover_interrupted_reassessments` 处理中断的重评。
- 受控重评读取持久 observation（含 archived 允许，forgotten/rejected 跳过），重建 Organizer payload，复用 `dream::request_plan` 与 `apply_stored_plan_with_override(..., true)`，随后执行 opt-in 自动提交策略并通过事件回报；重评不绕过风险策略/审批/提交权威。
- 冲突提案重评：从持久提案证据重建 Organizer，应用时对旧冲突提案执行 superseded 拒绝，新提案进入常规审批；绝不自动应用或覆盖人工版本。

## 3. UI 投影与操作

- Desktop「待处理」：列表（状态/kind/原因/路径/证据数/来源数/更新时间）、详情（原始 Observation、Source、可信等级、涉及节点、重评产生提案、审计历史）、动作 Resolve/Defer/Ignore/Reopen/Reassess；`Reassessing` 时显示进行中并禁用动作；完成后刷新权威列表。
- TUI 待处理 tab：列表/详情/动作（`s/d/x/o/e`），委托同一 typed commands。
- 审批中心提案详情显示 `attention_issue_ids` 链接，点击跳转待处理。

## 4. 证据

- `capabilities/leveler-mindspace/tests/r3_direct_and_attention.rs`：6 项通过，覆盖 issue 持久/去重/动作/重开、重评持久 op id/重启恢复、no_op 排除、证据引用。
- `products/codeleveler/leveler-app/tests/mindspace_integration.rs`：`r3_dream_defer_and_conflict_issues_persist_and_no_op_creates_nothing`、`r3_conflicted_proposal_can_be_reassessed_into_controlled_new_proposal` 通过。
- Desktop 确定性验收 `scripts/r3-attention-desktop.mjs`：真实 Electron + fixture tool-call provider；验证仅 2 个 defer/conflict（no_op 排除）、ignore→已忽略→reopen、defer→已暂缓→reopen→reassess→resolved、重载后状态持久；证据 `evidence/attention-desktop/attention-evidence.json`。

## 5. 限制

- 自动调度周期性重试/多日运行未做长时间 soak；重评由用户显式请求触发并有界，不依赖无限轮询。
- `no_op` 证据不进入待处理，但仍按原 Observation 生命周期保存/归档。
