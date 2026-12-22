# Dream → Proposal Integration

## 1. 流程

```text
Capture committed（MKP observation file）
  → ConsolidationStore claim（复用 R1 租约/generation）
  → 标记 Observation=claimed
  → MindSpaceService 读取当前 state/Vault + 本轮 claimed observations
  → 模型强制工具 record_mindspace_proposals（Structured JSON）
  → 宿主 normalize（证据归属、base revision/hash、路径、risk、secret、forget）
  → persist_external_plan（复用 consolidation_external_plans）
  → create_proposal（R1 ProposalStore 状态机；operation_id 幂等）
  → settle Observations（cited→proposed，未引用→archived）
  → complete_external_plan（归档 observation 文件）
```

Dream 从不直接写 Vault。Vault 写入只由 `MindSpaceService::commit_proposal` / `proposal::commit_proposal`（KnowledgeCommitAuthority）完成。

## 2. 模型 Schema 与宿主约束

- 工具：`record_mindspace_proposals`，输入 `{proposals:[...]}`，最多 16 条；每条 `op` 限定 `create_node | update_node | set_status | create_relation`。
- `#[serde(deny_unknown_fields)]` 拒绝模型自带 `risk`、`base_revision`、hash 或任何未知字段（单测 `model_plan_rejects_model_supplied_risk_and_unknown_fields`）。
- 证据必须是本 lease claimed 批次中存在且未被 forgotten/rejected 的 `observation_id`（或精确相对 capture path）；伪造/无关证据整批拒绝（单测 `normalize_plan_rejects_fabricated_evidence_and_out_of_bounds_paths`）。
- 路径拒绝绝对路径、`..`、反斜杠、非 `.md`；标题/类型长度与控制字符受控。
- 宿主始终从当前 state 读取 `node_id/path/base_revision_id/content_hash` 作为 `base_targets` 与 `Change` base；模型不能指定 base。
- 风险策略：
  - `low_auto` **仅**当 `create_node` 路径位于 `00-收件箱/`、目标路径/ID 当前不存在且通过 secret/forget/路径校验；经 `create_proposal` 策略自动 `approved`（仍须显式 `commit_proposal` 才写 Vault）。
  - 其他所有 `create_node`（收件箱外）、`update_node`、`set_status`、`create_relation` 一律 `requires_approval`，初始 `pending`。
- 模型输出文本再次经过 session secret 投影；Vault candidate 处再次 `ensure_no_secret`。
- create-node ID 由 `(space, path)` 确定性生成；relation ID 由批次 op+index 生成。这样同一被拒绝变更在后续 Dream 批次中仍得到相同 suppression fingerprint（修复了重新生成 node id 绕过拒绝抑制的问题，见单测 `rejected_suppression_applies_before_a_later_plan_can_recreate_it`）。

## 3. 崩溃恢复与幂等

- 外部计划 JSON（`StoredPlan`）包含每条 proposal 的确定性 `operation_id/kind/risk/base_targets/changes/evidence_observation_ids/source_ids/origin`。
- 计划推进到 `planned` 后崩溃：重启 `ConsolidationStore::claim` 回收 durable plan；`execute_dream_lease` 直接读取 `external_plan` 应用，不重新调用模型（测试 `restart_recovery_resumes_persisted_external_plan_without_model_call` 断言 provider 请求数不变）。
- `create_proposal` 按 `origin.operation_id` 幂等；重复应用不会产生第二条 Proposal/Revision。
- 已持久化计划恢复时不再重复 `persist_external_plan`（避免格式化差异造成 hash conflict）。
- Provider 失败/非法输出：`fail_retryable` 释放 claim，不产生 Proposal，Observation 与 capture 文件保留重试（测试 `dream_provider_failure_keeps_observation_retryable_and_creates_no_fake_proposal`）。
- 完成后 observation status：被 proposal 引用→`proposed`；未引用/全被抑制/空计划→`archived`；forgotten 永不复活。

## 4. CLI 最小治理面

`leveler mindspace proposals list|show|approve|reject|defer|resume|commit|history` 与 `mindspace observations`：

- approve/reject/defer/resume 通过 `proposal::decide_proposal`，可选 `--hash` 与用户检查过的 `content_hash` 比对；不匹配拒绝。
- commit 调用 `MindSpaceService::commit_proposal`；审批与应用分离；未批准/已冲突/状态不合法由 R1 状态机拒绝。
- history 读取 append-only `proposal_events`。
- `mindspace_commands::proposals_and_observations_cli_are_hash_bound_and_commit_through_authority` 用真实构建的 `leveler` 进程验证 show/list/错 hash 拒绝/approve/commit/history/observations。

## 5. 人工编辑冲突

- 审批后、提交前人工修改 Vault：R1 CAS exchange/Commit Authority 检测 base 不一致，返回 `CommitOutcome::Conflicted`，Proposal 标 `conflicted`，用户字节保持不变；集成测试 `approved_update_proposal_conflicts_with_human_edit_without_overwriting` 验证。
- 并发同 base 写入的 R1 8 线程测试在 R2 实测暴露 0 winner 竞态；在 `exchange::write_prepared` 增加按路径进程内互斥锁，修复后连续 11 次通过。跨进程提案写入仍由 MindSpace scope lease 串行；直接多进程裸 exchange 不在本轮承诺范围。
