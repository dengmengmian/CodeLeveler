# 知识质量与多 Space 隔离

## 继承的质量基线与 R5 复核

| 质量维度 | 既有证据（R2+ / R4 / R4.1） | R5 复核 |
| --- | --- | --- |
| 分类/去重/更新/关系/冲突/无意义提案 | 124 条人工标注语料 `mindspace-organizer-corpus-v1`（zh 62/en 62，17 场景）：确定性 Gates 124 样本全过；真实 A/B 精确决策 96.0%（119/124），update 100%、conflict 100%、relation 100%、无意义提案 0%、安全 100%，4 个 Gate 拒绝样本保留 | 未重写 Organizer/Prompt；`leveler-mindspace` 全测试通过；真实 Provider 产品路径重新验证 Capture→Dream→Proposal→Commit→Recall |
| 来源/可信等级 | `r4_assets` 17 tests、`r41_visual` 5 tests、R4.1 真实视觉 10 类样本 | 全通过；模型派生仍 `model_derived`/`claimed`，不自动 verified |
| 人工修改保护 / CAS | `proposal_commit` 9 tests、`r3_direct_and_attention` 6 tests | 新增 `r5_quality::stale_model_proposal_conflicts_instead_of_overwriting_human_edit` PASS：等待审批期间外部人工编辑后提交旧提案返回 `Conflicted`，文件保留人工内容且拒绝覆盖 |
| 多 Space 隔离（查询/关系/资产） | `search_and_index::spaces_are_query_and_relation_isolated_in_shared_state`、`r4_assets::assets_stay_isolated_between_spaces_sharing_one_state_database` | 既有测试 PASS；新增 `r5_quality::forget_is_space_scoped_and_never_resurrects_in_shared_state` PASS：共享 state 双 Space 同路径同正文得到不同节点身份/内容哈希，A 遗忘不删除 B、B 检索/节点/vault 保留，A reconcile+rebuild 不复活，A 重建同内容被抑制而 B 可独立采纳 |
| 遗忘后不复活 | `forget_safety`（双 revision purge、blob/index/suppression、重建/重建文件拒绝） | 全 PASS；恢复旧备份的复活由 `restore_preflight` 默认阻断（见 `forget-and-restore-safety.md`） |
| 语言/目录策略 | R2+ 124 样本语言/Gates；R4.1 verify 英文目录/ASCII 名 | 未改策略；真实产品验收仍断言英文系统目录与 ASCII 文件名 |
| 回归基线 | 124 样本作为既有基线被保留，不替代长期真实使用 | 见下“范围限制” |

## R5 新增质量测试

- `capabilities/leveler-mindspace/tests/r5_quality.rs`：
  - `forget_is_space_scoped_and_never_resurrects_in_shared_state`
  - `stale_model_proposal_conflicts_instead_of_overwriting_human_edit`
- `r5_backup.rs`：10 tests（含 forget revival 阻断/显式覆盖、外部引用、manifest 不泄漏正文、active lease 阻断）。
- 全 `leveler-mindspace` 测试集（含 r5 新增）通过；见 `evidence/mindspace-all-tests.log`。

## 范围限制（诚实披露）

- 124 条标注语料为历史基线；R5 未新造人工标准答案的大规模长期真实会话语料。
- 真实模型质量仅在短时有界真实 Provider 场景实测，不宣称“长期数日真实使用的完整知识质量分布”已经覆盖。
- 质量指标（Observation/Proposal/Applied/Rejected/Deferred/Conflict/No-op/重复率/无来源率/回忆准确率等）只有历史 124 样本+结构化测试计数；完整在线仪表统计未持久化成本轮新增指标系统，避免另建第二套统计源。
