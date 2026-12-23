# Organizer 成本基线（同口径 124 样本，真实 Provider）

## 结论

当前 R5/R5.1 起点在同一 124 样本语料、同一 Provider/Model/Prompt 版本和同一评测器下，三轮真实 A/B 的 **R2+ Organizer 中位输入 363,744 / 输出 21,983 / 合计 385,727 tokens**；与历史 R5 文献记录的 384,216（362,431 + 21,785）基本一致（+0.39%），确认历史 +174.6% 增幅可复现，环境/语料口径可比较。历史 96.0% 准确率在当前模型快照下本轮基线中位为 91.1%，波动来自模型非确定性与 7–8 条 gate 拒绝（主要是 en 模式返回中文文件名 stem 与 `no_op` 携带 `node_id`）；该差异如实保留，优化对比以本轮同模型三轮基线为准，同时参考历史 96% 目标。

## 同口径核对

| 项 | 值 | 证据 |
| --- | --- | --- |
| 语料 | `mindspace-organizer-corpus-v1`，124 样本（zh 62/en 62），fixture `products/codeleveler/leveler-app/tests/fixtures/mindspace_organizer_samples_v1.json` | `baseline-audit.md`；`corpus_version` in logs |
| 场景 | project_decision 16, bug_fix 12, test_failure 8, ephemeral_status 8, project_experience 10, generic_tech 12, learning_area 8, resource_reference 4, inbox_capture 4, duplicate_existing 8, update_existing 8, contradiction 6, relation 4, uncertain_evidence 4, mixed_language 4, sensitive 4, forgotten 4 | fixture |
| Provider / Model | DeepSeek `deepseek/deepseek-flash`，`openai_chat`，temperature=0，reasoning_effort=low，thinking_flag，`thinking_supports_forced_tool_choice=false` | `organizer_eval.rs` config |
| Prompt / Schema | `knowledge-organizer-v1` + `knowledge-evolution-v1`（基线时文本 7,280 chars；schema `knowledge-organizer-v1.schema.json`） | git HEAD prompts |
| 上下文预算/并发 | 每样本 1 个 claimed observation + 最多 12 个 similar nodes（语料实际 existing_nodes 0/1/2）；并发 4；`clamp_auxiliary_request_budget(..., 16K)`；输出受工具 schema/16 items 限制 | `organizer_eval.rs` |
| 重试策略 | 评测每个管线每样本一次工具调用；无评测层重试；provider 传输失败计 gate_error/provider | 评测代码 |
| 统计口径 | Provider `TokenUsage`：`input_tokens`（含 cached 子集）、`output_tokens`；新增记录 cached/fresh/reasoning；通过/失败样本都计入输入输出；不估算替代实测 | 日志 JSON |
| 评分 | 精确 decision 匹配、create category、update 目标、conflict 目标、relation 类型、无意义提案、安全、重复创建、gate 错误；未改评分器 | `organizer_eval.rs` |

## 基线三轮结果（真实 Provider，2026-12-23）

日志：`evidence/organizer/baseline-r5_1-3rounds.log`（每轮约 167–173s，124×2 调用）。

| 轮次 | 精确决策 | Gate 拒绝 | Input tokens | Output tokens | 合计 | 平均延迟 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 91.1% | 8 | 363,740 | 22,211 | 385,951 | 2,954 ms |
| 2 | 91.9% | 7 | 363,744 | 21,964 | 385,708 | 2,780 ms |
| 3 | 91.1% | 8 | 364,248 | 21,983 | 386,231 | 2,840 ms |
| **中位** | **91.1%** | **8** | **363,744** | **21,983** | **385,727** | **2,840 ms** |

补充观测：无意义提案率 0%（三轮），安全样本 100%（三轮），重复创建尝试 0，update 选择正确率 100%，conflict/relation 100%，category 匹配 80.8–84.6%；gate 错误集中在 `language_gate`（en 模式返回中文 stem，4 条/轮）与 `schema_gate`（`no_op` 额外携带 `node_id`，3–4 条/轮）。

## 成本构成基线（同口径测量）

确定性测量测试：`organizer_eval::organizer_prompt_cost_composition_measurement`（无网络；使用共享 `leveler-model` 估算器）。

| 组成（基线配置） | 值 |
| --- | ---: |
| 系统 prompt 文本（organizer+evolution） | 7,280 chars |
| 工具 schema | 1,825 bytes（pretty 文件；wire 紧凑序列化） |
| 平均 payload | 2,306 bytes/样本（124 合计 286,005） |
| 平均 observation statement | 110.8 chars/样本（合计 13,736） |
| existing node 内容合计 | 1,652 chars/124（仅 26+4 样本有 1–2 个节点） |
| 实际 Provider 平均输入 | 2,933.4 tokens/样本（363,740/124） |
| 实际 Provider 平均输出 | 179.1 tokens/样本（22,211/124） |
| 缓存输入（插桩单轮，见下） | 285,696 tokens（占输入 78.4%） |
| Fresh Input（插桩单轮） | 78,533 tokens |
| 说明 | 语料中 94/124 样本无已有节点；无跨样本重用上下文；无重试/无变化跳过场景 |

## Fresh Input 插桩轮

基线三轮原始日志未记录 cached 细分（历史评测口径只统计 input/output）。为完成“Fresh Input 降低 ≥30%”目标，给评测器增加只读字段记录后，以原基线 prompt/payload 重跑一轮插桩基线：
`evidence/organizer/baseline-instrumented-round.log`：input 364,229 / cached 285,696 / fresh 78,533 / output 22,373 / exact 93.5% / gate 6，与三轮基线区间一致。该轮仅用于 cached/fresh 同口径比较，不替换三轮基线中位数。

## 历史与当前差异

- 历史 R2+（较早模型快照）：124 样本 384,216 total（in 362,431 / out 21,785），exact 96.0%，gate 4。
- 本轮基线中位：385,727 total（+0.39%），exact 91.1%，gate 8。token 口径高度一致；质量差异来自模型输出稳定性（同一代码、同一 prompt、temperature 0 仍有 91.1–93.5% 波动），不是评测口径变化。后续优化以本轮同模型三轮及历史 96% 作为双层参照。
