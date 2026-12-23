# R5 Final 知识质量与 Organizer 回归

## 结论

Organizer Prompt（`knowledge-organizer-v1.md`、`knowledge-evolution-v1.md`）、Schema、Quality/Governance Gate、Model Resolver 与评分/语料代码在 `8d54bd97`→最终候选均未被修改（`git diff 8d54bd97 7cd626aa` 非 docs 0 行；本轮 `d76f50db..c25db416` 亦不触达 `organizer.rs`、`organizer_eval.rs`、`dream.rs`、`reassessment.rs`、`prompts/mindspace/*` 或 `knowledge_quality`）。因此 R5.1 的 124 样本 × 3 真实 Provider 轮次结果可继承；本轮重新执行了确定性 Gate、Prompt/Payload 成本构成测量、历史失败样本覆盖检查、中文 Recall Fallback 回归与真实 Provider 4 样本冒烟，全部通过。

## 继承的真实 A/B（R5.1，代码未变）

来源：`docs/dev/mindspace-r5-1/organizer-ab-results.md`、`knowledge-quality-regression.md`、`evidence/organizer/`（本轮未重跑 3×124 昂贵实验）。

| 指标 | 基线中位（3 轮） | 候选中位（3 轮） | 变化 |
| --- | ---: | ---: | ---: |
| 样本数 | 124 | 124 | — |
| 精确决策准确率 | 91.1% | **97.6%**（97.6 / 97.6 / 100.0） | +6.5 pp |
| Gate/解析拒绝中位 | 8 | **0**（R2 含 1 次 Provider 传输错误不计为结构失败） | -8 |
| Total Token | 385,727 | **266,393** | **-30.94%** |
| Input Token | 363,744 | 247,942 | -31.83% |
| Output Token | 21,983 | 18,451 | -16.07% |
| Fresh Input（插桩基线单轮 vs 候选中位） | 78,533 | **25,879** | **-67.05%** |
| Cached Input | 285,696* | 220,416 | -22.85%* |
| 无意义提案率 | 0% | 0% | 不退化 |
| 安全样本通过 | 100% | 100% | 不退化 |
| 重复创建尝试 | 0 | 0 | 不退化 |
| Update/Conflict/Relation 准确率 | 100% / 100% / 100% | 100% / 100% / 100% | 持平（R2 S098 1/24 保守 conflict 波动保留） |

\* Cached/Fresh 基线来自历史插桩单轮；三轮 baseline total 中位不依赖插桩值。

## 本轮重新验证

### 1. 确定性 124 样本 Gate（无网络）

命令：`cargo test -p leveler-app --lib --locked mindspace::organizer_eval::deterministic_corpus_gate_evaluation -- --nocapture`
证据：`evidence/gates/test-organizer-deterministic.log`（PASS 1/1）。

- `samples=124`，17 类场景（update_existing/duplicate_existing/contradiction/forgotten/sensitive/mixed_language/project_experience 等）全部执行。
- Gate 计数：`dedup_gate=8`、`evidence_gate=128`、`evolution_gate=22`、`governance_gate=4`、`identity_gate=8`、`language_gate=78`、`schema_gate=78`。
- 覆盖负例：伪造证据/来源拒绝、secret 拒绝、forgotten 抑制、重复创建拒绝、更新补丁最小化、保留 MKP frontmatter、重复关系拒绝、反向语言文件名拒绝、conflict 不覆盖旧笔记、no_op/defer 不产生无意义提案。
- 历史失败样本（来自 R5.1 报告）：en 中文 stem `language_gate`、`no_op` 携带 node_id `schema_gate`、`S098` update→conflict 保守波动、`S110/S118/S120` defer/no_op 差异；本轮确定性门禁全部通过；S098 类保守冲突路径由 `r5_quality::stale_model_proposal_conflicts_instead_of_overwriting_human_edit` 与 `mindspace_integration::approved_update_proposal_conflicts_with_human_edit_without_overwriting` 回归覆盖。

### 2. Prompt / Payload 成本构成（124 样本确定性）

命令：`cargo test -p leveler-app --lib --locked mindspace::organizer_eval::organizer_prompt_cost_composition_measurement -- --nocapture`
证据：`evidence/gates/test-organizer-prompt-cost.log`（PASS 1/1）。

| 指标 | Legacy R2（候选对照） | R2+ Organizer 优化配置 |
| --- | ---: | ---: |
| System prompt bytes | 1,320 | 5,104 |
| System estimate tokens | 538 | 1,585 |
| Payload avg bytes / sample | 755 | **454** |
| Payload total bytes (124) | 93,718 | **56,357** |
| Payload estimate tokens avg | 193 | **118** |
| Fixed + payload estimate tokens avg | 198 | **131** |
| Existing node content chars | 1,652（total） | 1,652（total） |
| Observation statement chars | 13,736（total） | 13,736（total） |

说明：优化配置把固定 prompt 扩大以换取 payload 显著缩小与更高的决策质量；真实 Provider 端到端成本收益继承 R5.1 三轮 A/B（Cached/Fresh 与总 Token 均下降）。固定估算器口径与本轮测量一致。

### 3. 真实 Provider 最小冒烟

命令：`api_key_env=DEEPSEEK_API_KEY 的 cargo test -p leveler-app --lib --locked mindspace::organizer_eval::real_provider_organizer_smoke_zh_en -- --ignored --nocapture --test-threads=1`
证据：`evidence/gates/test-organizer-real-provider-smoke.log`（PASS 1/1，DeepSeek `deepseek/deepseek-flash`，4 samples）。

| 指标 | 结果 |
| --- | --- |
| Samples | 4 |
| Exact decision accuracy | **100%**（4/4） |
| Category match | 100% |
| Filename language | 100% |
| English path policy | 100% |
| Parse/gate errors | **0** |
| Meaningless proposals | 0 |
| Duplicate creation attempts | 0 |
| Input / Output tokens | 7,859 / 613 |
| Cached / Fresh Input | 7,168 / 691 |
| Avg latency / max latency | 3,263 ms / 3,559 ms |
| 对照 Legacy R2（同 4 样本） | filename_language 50%、path_english 0%、fresh input 1,446 |

### 4. 中文自然语言 Recall Fallback 回归

- 集成回归：`mindspace_integration::chinese_natural_language_query_recalls_topic_after_generic_prefix` 本轮 PASS（`evidence/gates/test-app-mindspace.log`）。
- 修复逻辑（R5.1 引入，本轮保持）：`recall_fallback_terms` 对整句 query token 均匀抽样 ≤24，避免中文自然语言问题前缀占满 fallback token；真实 Desktop R51 新 Session 中英文代号召回均 `true`（`evidence/desktop-real/r51-real-evidence.json`）。
- 检索仍为词法 FTS + 同语言 fallback；跨语言语义召回不承诺（见 `release-gap-ledger.md`）。

### 5. 质量相关安全/权限回归

- `r5_quality`（Forget space 隔离/不复活 + stale proposal CAS 不覆盖人类编辑）PASS。
- `proposal_commit`（approval/apply 分离、幂等、CAS、非法状态、secret 拒绝、并发审批）PASS。
- `mindspace_integration`（恶意/不可信数据包装、secret 脱敏、Forget 后 Capture/Proposal 不复活、人类编辑冲突）PASS。
- Organizer/R41/Assets 确定性 gate 与真实 smoke 中伪造/敏感/遗忘样本 100% 安全路径通过。

## 未验证项

- 124 样本为人工标注规则语料，不等同长期真实用户 Vault 分布；真实多日 Dogfood 未执行（Phase 6 DEFERRED）。
- 非 DeepSeek Provider 的 Organizer A/B 未测；Prompt 与 payload Provider 无关，但输出风格/缓存行为可能不同。
- 模型非确定性仍可能导致单样本 class 级波动（保守方向进入人工审核）；不将单次 4 样本冒烟外推为统计证明。
- 完整 100 对话 / 10 编码任务 A/B **NOT_RUN**。