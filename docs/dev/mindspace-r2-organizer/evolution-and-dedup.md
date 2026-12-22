# Knowledge Evolution & Deduplication

## 1. 演化规则（`knowledge-evolution-v1` + 宿主 Gates）

- **先查重/补强再新建**：payload 提供 FTS 相似节点 + 最近节点 + 关系；prompt 要求已有覆盖时
  `no_op`/`update_existing`，只有真正新知识才 `create_new`。
- **最小补丁**：`update_existing` 仅 `PatchNode`；宿主校验节点存在且非 Deleted/Superseded、
  `old_text` 与 `new_text` 非空不同、当前 Vault 文件 hash 与 state 一致（基线未变）、
  `old_text` 在文件中恰好出现一次、整篇替换（`old_text` 占当前文件 >75% 或等于全文）拒绝；
  保留未知 frontmatter、人工正文、Source、Relation、Revision。
- **冲突**：`conflict` 必须指向存在的非删除 `node_id` + 非空 reason；只记录 assessment 并
  在 activity `last_plan_decisions.conflict_node_ids` 暴露；不写 Vault、不生成覆盖性提案。
  现有集成测试断言冲突后文件字节不变。
- **替代/关系**：8 类关系：`related_to, belongs_to, depends_on, supports, contradicts,
  supersedes, derived_from, applies_to`；`from`/`to` 必须为同 Space 已存在非删除节点且不同；
  重复非 Rejected/Deleted 关系拒绝；`supports/contradicts/supersedes` 要求证据至少含一个
  active real Source；相似性不等于 supports、时间先后不等于 supersedes（prompt 规则 +
  证据/来源 Gate）；`supersedes` 关系本身仍需审批；SetStatus 变更仍需独立提案，不做隐式
  多目标原子操作。
- **时间有效性**：prompt 要求过期事实不冒充当前状态；未实现自动 valid_from/valid_until 推断。
- **防复活/拒绝抑制**：Forget 归一化文本/行/路径指纹在 Organizer 生成 title/content/
  update new_text 时检查（Evolution Gate），R1 `create_proposal`/commit 仍二次校验；被拒
  提案的确定性 operation/关系/node id 与 suppression key 保持，重新整理不会通过新标题/
  路径绕过。
- **幂等**：重复批次/已归档 Observation 不再 claim；`proposal_operations` 唯一约束 +
  deterministic operation id 保证崩溃重放不重复；`no_op` 计划无提案；评估显示无意义提案 0%。

## 2. Dedup Gate 细节

- 路径去重：`normalized_path_key` = Unicode NFC + 小写；对 state 全量节点路径（含 deleted
  防路径复用）与磁盘存在检查；规范化冲突拒绝。
- 内容去重：使用共享 `leveler_mindspace::forget::normalized_text_fingerprint`（alnum lower
  归一化 BLAKE3）比较候选完整 `# title

content` 与正文（剥离前导 H1）对全部现有节点文件
  正文的指纹；重复拒绝并提示 no_op/update_existing。
- 相同 Node ID/operation ID/关系重复：Identity/Evolution Gates 拒绝或 R1 幂等返回。
- `no_op/defer/conflict`/`no_op` empty plan：无 Proposal；证据 Observation 统一归档
  （`settle_observations` 仅对 proposal cited 且非空/非全抑制标 Proposed，其余 Archived）。
- 重复整理稳定性：同一 Observation 已 proposed/archived 不再重新 claim；拒绝抑制覆盖
  重新生成 node id 的旧 R2 漏洞场景（单测 `rejected_suppression_applies_before_a_later_plan_can_recreate_it`）。

## 3. 验证

| 范围 | 测试/证据 |
| --- | --- |
| 创建/更新/去重/冲突/no_op | `organizer::tests::create_then_update_dedup_and_no_op_stability`、`create_new_generates_host_paths_language_and_risk_policy` |
| 拒绝抑制跨批次 | `organizer::tests::rejected_suppression_applies_before_a_later_plan_can_recreate_it` |
| 关系目标/证据/重复 | `organizer::tests::relation_requires_real_nodes_distinct_and_not_duplicate`；确定性语料 relation 4 样本 commit 成功 |
| 最小补丁/整篇拒绝/保留元数据 | 确定性语料 `update_existing` 8 样本（approve+commit，断言 new_text 与 mkp 保留、整篇 rewrite 拒绝） |
| Forget 防复活 | 语料 `forgotten` 4 样本；R1 `forget_safety` 6 项；集成 `forgotten_content_is_not_resurrected_by_later_capture_or_proposal` |
| 冲突不改写 | 确定性语料 `contradiction` 6 样本；集成 `organizer_noop_defer_and_conflict_are_surfaced_without_vault_writes` |
| 真实模型演化质量 | A/B 日志：update/conflict/relation 准确率 100%，无意义提案 0/38，安全 8/8 |
