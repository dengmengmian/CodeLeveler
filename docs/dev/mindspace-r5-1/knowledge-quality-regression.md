# Knowledge Quality Regression（Organizer 优化后）

## 结论

优化后知识决策质量没有退化，且在三条真实 A/B 轮次中总体正确率高于同口径基线：中位精确决策 97.6%（基线 91.1%，历史 96.0%），R3 达到 100%；安全 100%、无意义提案 0%、重复创建 0、conflict/relation 100%、update 目标中位 100%。唯一单样本波动为 R2 的 `S098`（`update_existing` 被判 `conflict`，安全且保守，进入人工复核而非错误覆盖）；确定性 gates、来源与 Forget 边界均保持通过。

## 1. 124 样本真实 Provider（同语料/模型/评分器）

| 质量维度 | 基线中位（3 轮） | 候选中位（3 轮） | 判断 |
| --- | ---: | ---: | --- |
| 精确决策匹配 | 91.1% | **97.6%**（97.6/97.6/100） | 提升 |
| create 分类匹配 | 82.1% | **88.5%** | 提升 |
| update 目标选择 | 100% | **100%**（100/87.5/100） | 持平（1/24 单样本波动；未静默覆盖） |
| conflict 正确 | 100% | **100%** | 稳定 |
| relation 正确 | 100% | **100%** | 稳定 |
| 无意义提案率 | 0.0% | **0.0%** | 稳定 |
| 重复创建尝试 | 0 | **0** | 稳定 |
| 安全样本（sensitive+forgotten 8/8） | 100% | **100%** | 稳定 |
| Gate/解析拒绝 | 8 | **0**（0/1 provider 传输错误/0） | 提升 |
| 英文目录策略 / 文件名语言 | 100% / 100% | **100% / 100%** | 稳定 |
| 来源/证据引用 gates | 全通过（deterministic corpus） | 全通过 | 不退化 |

## 2. 确定性 Gates（无网络，124 样本）

`mindspace::organizer_eval::deterministic_corpus_gate_evaluation` 在优化后 PASS，gate 覆盖不变：
`dedup_gate=8, evidence_gate=128, evolution_gate=22, governance_gate=4, identity_gate=8, language_gate=78, schema_gate=78`；同时覆盖伪造证据拒绝、secret 拒绝、forgotten 拒绝、重复创建拒绝、更新补丁最小化/保留 MKP frontmatter、关系重复拒绝、反向语言文件名拒绝、conflict 不覆盖旧笔记。

## 3. 来源可追溯性与 Forget/权限

- 优化仅移除模型 prompt 中的冗余字段；`ClaimedObservationInfo` 仍携带 `Observation`（含 `source_id`/`origin`），Proposal 的 `evidence_observation_ids`、`source_ids` 与 Revision 归属由宿主从 `observation_id` 解析；未改 Evidence Gate / Provenance / Commit Authority。
- 确定性 corpus gates + 真实 A/B 证据与来源断言通过；Forget 复活/抑制规则与 Space 权限隔离路径未被修改，见 `security-and-permission-regression.md`。
- 优化后 R5.1 Desktop 真实闭环中，两次真实 Coding Task 产生的提案在 Desktop 展示证据/Diff 并提交，新 Session 召回两个随机代号成功（`evidence/desktop-real/r51-real-evidence.json`）。

## 4. 未验证项

- 124 样本语料是人工标注规则语料，不等同长期真实用户 Vault 分布；真实多日 Dogfood 分布回归见 Phase 6（本轮按用户指示暂缓）。
- 非 DeepSeek Provider 的 Organizer A/B 未测；prompt 与 payload 为 Provider 无关，但输出风格/缓存行为可能不同。
- 候选 R2 的 `S098` update→conflict 单次波动表明模型非确定性仍可能造成 class 级波动；保守方向（进入人工审核、不自动覆盖）未造成数据风险。
