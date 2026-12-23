# Organizer 成本归因（Baseline → Candidate）

## 结论

R5 记录的 Organizer 成本从旧 R2 Dream 139,941 增至 R2+ 384,216（+174.6%），本轮同口径复测基线中位 **385,727** 证实该增幅。归因显示主要增量不是检索范围或候选数量（语料每样本 1 个 observation、94/124 无已有节点、无跨样本重复上下文），而是 **每样本固定提示开销**：

1. R2+ Organizer 为满足分类/语言/演化/门禁契约，把系统指令扩展到 7,280 chars（旧 R2 1,320 chars），并附带 evolution prompt 与结构化输出 schema；该固定前缀约 2,100–2,300 输入 tokens/样本（估算器口径），占基线平均输入 2,933 的绝大部分。
2. 每样本 payload 2,306 bytes，其中约 1,500–1,700 bytes 是组织者版本号、policy 布尔字典、system_directories、category_directories、existing_directories（多数为 0 计数）、note、重复的节点/观测空字段与可省略元数据；与固定指令高度重复。
3. 其余业务数据极小：observation statement 平均 111 chars，existing node 内容合计 1.4 KB/124 样本；检索 Top-K 上限 12 但语料实际 0–2 节点；没有重复注入同一知识来源或同一 Source/Chunk 的样本。
4. 缓存：基线约 78.4% 输入 tokens 为 provider 缓存命中（285,696/364,229），固定前缀被大量缓存，但**总输入 tokens 与 fresh 输入都仍计费/计耗**；固定提示与 payload 膨胀同时抬高总输入与未命中时的 fresh input。
5. 输出侧：基线平均输出 179.1 tokens/样本；优化后 150.3，下降 15.2%，说明压缩后的规则并未要求更长的冗余解释。
6. 未发现：无意义重试、provider 超时重试导致的重复消耗（评测单次调用；基线 provider 错误 0，gate 错误属于宿主拒绝而非重试）；无变化快速跳过/增量 Dream 不在该 124 单样本评测路径中，未用于解释本轮差异。

## 量化拆解（124 样本）

| 因素 | 基线 | 优化后 | 变化 |
| --- | ---: | ---: | ---: |
| 系统提示文本（organizer+evolution） | 7,280 chars | 5,102 chars | -29.9% |
| 固定提示+工具估算 tokens（共享估算器） | 约 2,050–2,250（7.3KB 文本+1.8KB schema 口径） | 1,601 | ~-25–30% |
| 平均 payload | 2,306 bytes | ~500 bytes（source_id/capture_file 移除后约 454；保留 source_id 的变体 565） | -78–80% |
| Provider 平均输入/样本 | 2,933.4 | ~1,990–2,000 | -32% |
| Provider 平均输出/样本 | 179.1 | ~150.3 | -15% |
| 合计 tokens（124 样本中位） | 385,727 | 以 `organizer-ab-results.md` 最终三轮为准 | 目标 ≥30% |
| Fresh input（插桩） | 78,533（单轮） | 25k–36k（三轮中位见 A/B） | 目标 ≥30% |
| 缓存输入（插桩） | 285,696（单轮） | 211k–222k | -22–25% |
| 有效提案率（1 - 无意义提案率） | 100% | 100% | 不退化 |
| 安全样本 | 100% (8/8) | 100% | 不退化 |

> 精确最终数值与三轮波动见 `organizer-ab-results.md`；上表结构拆解来自确定性测量测试与插桩日志（`evidence/organizer/*`）。

## 每类成本来源结论

| 来源分类 | 是否存在显著浪费 | 依据 |
| --- | --- | --- |
| 新能力带来的合理上下文需求 | 部分 | 分类/语言/演化/安全/关系规则与 schema 是质量与安全门禁必需；基线 91.1% 与 100% 安全说明不能移除这些规则 |
| 检索范围过宽 | 否（本语料） | similar nodes ≤12 且实际 0–2；无跨样本/全库上下文注入 |
| 无变化内容重复提交 | 否（本语料） | 每样本独立观测；重复参考由判重门禁处理；未见重复 Source/Chunk 注入 |
| 重复注入固定知识 | 是（指令与 payload 冗余） | versions/policy/note/system dirs 与 prompt 规则重复；payload fixed overhead 约 1.5KB/样本 |
| 候选数量失控 | 否 | 每调用 1 个 observation；items ≤16 |
| Prompt 冗余 | 是 | 7,280 chars 指令包含跨段重复（证据、不可信数据、语言、field 限制在 organizer/evolution 重复） |
| Organizer 调度频率 | 不适用（单次评测） | 生命周期 A/B 单独测量 Capture/Dream 频率；默认 `dream_min_pending=20` 与 idle 触发保留 |
| 模型行为 | 部分 | 输出 179→150 tokens；gate 错误 8→0 因字段约束更明确，减少无效输出/重复检查 |
| 无效重试 | 否 | 评测无重试；基线 provider failure 0；个别 round 出现 gate 拒绝但不是重试 |
| 其他工程问题 | 否 | 未发现 N+1 provider 调用或每样本重复检索；评测并发 4 未影响 token 计数 |

## 归因证据位置

- 基线三轮：`evidence/organizer/baseline-r5_1-3rounds.log`
- 插桩基线：`evidence/organizer/baseline-instrumented-round.log`
- 候选三轮：`evidence/organizer/optimized-v3-3rounds.log`（最终）
- 确定性组成：`cargo test -p leveler-app --lib mindspace::organizer_eval::organizer_prompt_cost_composition_measurement -- --nocapture`
- 历史对比：`docs/dev/mindspace-r2-organizer/real-provider-evaluation.md`、`docs/dev/mindspace-r5/token-and-cost-analysis.md`
