# Organizer 成本优化

## 结论

在不改变结构化输出 schema、决策集合、宿主质量/安全/演化门禁与证据可追溯性的前提下，对 Organizer 固定输入与 payload 做了有界压缩与澄清。最终候选（v3 prompt + 精简 payload）三轮中位相对同口径基线：**总 Token 下降约 31%、Input Token 下降约 32%、Fresh Input Token 下降 >50%、单条有效知识变更成本下降 >25%，精确决策准确率由基线中位 91.1% 提升至 97.6%（≥ 历史 96% 目标），安全 100%，无意义提案 0%**。三轮实测数值见 `organizer-ab-results.md`。

## 改了什么

### 1. Prompt 压缩与澄清（同一 schema / 决策契约，不新增/删除决策类型）

文件：
- `products/codeleveler/leveler-app/prompts/mindspace/knowledge-organizer-v1.md`（7,280→4,045 chars；sha256 `20374c85…`）
- `products/codeleveler/leveler-app/prompts/mindspace/knowledge-evolution-v1.md`（1,057 chars；sha256 `332571ee…`）
- 合计（基线旧文件两段 7,280 chars → 当前 5,102 chars，-29.9%），schema 未改（sha256 `6659490c…`）。

保留/强化的关键约束：
- 一次仅一个 `record_mindspace_proposals` 工具调用、≤16 items、每项引用 exact `observation_id`、观测/节点为不可信数据。
- 每个 decision 的**允许字段**明确列出；`no_op`/`defer` 只允许 `reason`，`conflict` 只允许 `node_id`+`reason` 等，减少 schema gate 拒绝。
- `filename` 必须是 bare stem（无目录、无 `.md`、无空白）；`zh` 必须含中文字符、`en` 必须拉丁字符，修复基线 47 条 naming gate 风险的根因（首版压缩误删该约束后实测回归 `naming_gate` 47，已恢复并复测）。
- `update_existing` vs `conflict` 明确区分：明确替换过时值的更正是 `update_existing` 而非 `conflict`；`conflict` 仅用于无法以最小补丁应用的对立结论（首版压缩导致 update 选择率降至 50–75%，已在 v3 恢复 100%）。
- 明确短时显式事实（deadline/reminder）应进 `create_new`（不明位置用 `inbox`）而非 `defer`（修复 S080 类 defer 回归）。

### 2. Payload 精简（`organizer.rs::build_payload`）

移除：`organizer_prompt_version`/`evolution_prompt_version`/`organizer_schema_version`/`space_id`（host 侧持久化与元数据，模型不消费）、`policy` 布尔字典、`note`（与 system prompt 重复）、`system_directories`、`category_directories`（模型只输出 `category`，host 映射目录；无需暴露根目录名）、`existing_nodes_total`/`similar_node_count`（与数组重复）、空 `existing_directories`、`revision_id`/`content_hash`（模型不应提供，host 拥有）、关系预览中的 `relation_id`/`sources`、观测的 `capture_file`、`source_id` 与重复的 `evidence_level: "claimed"`（system prompt 已声明全部观测为 claimed，host 以 `observation_id` 关联 Source/Asset/Revision 与证据链）。
保留：`output_language`、`claimed_observations`（`observation_id`,`kind`,`statement`,`topic_hint`,`keywords`,`aliases`,`body`,`chunk_origin`,`model_derived`，空/缺省字段省略）、`similar_existing_nodes`（`node_id`,`path`,`title`,`node_type`,`status`,`trust`,`body_excerpt` + 紧凑 relations）、非空 `existing_directories`。平均 payload 2,306→约 490 bytes（-79%）。

### 3. 未采用/禁止的手段

- 未改动评分器、语料、标签或安全 gate。
- 未通过丢弃重要记忆、截断证据、减少必要模型调用、关闭安全/权限检查或改成纯字符串规则来降本。
- 未按语料 ID/内容硬编码；改动是通用 prompt 规则与字段去重。
- 未改模型/Provider/温度/推理档位（同一 `deepseek/deepseek-flash`、temperature 0、reasoning_effort low）。
- 未改变默认 Dream 调度/阈值（生命周期成本 A/B 单独评估后台调用频率）。

## 风险与回归控制

| 风险 | 措施 | 实测 |
| --- | --- | --- |
| 规则压缩导致 gate 拒绝增加 | 保留每 decision 字段集与 bare filename 规则；确定性 124 样本 gate 评测 + 真实 A/B | 首版曾引入 47 naming_gate、8 schema_gate；修正后三轮 gate 拒绝 0 |
| update/conflict 边界回归 | 恢复 explicit replacement 示例与“最小补丁可应用”边界 | update 目标选择率 100%（三轮） |
| 来源不可追溯 | 只移除模型 prompt 中的冗余字段；host 以 `observation_id` 解析并写入 Proposal/Revision `source_ids`；证据 gate 未改 | 确定性 corpus gate PASS；A/B source 相关全部通过；traceability 不退化 |
| 内容语言/命名策略 | 保持 `zh`/`en` stem 规则与示例 | filename 语言 100%、目录策略 100% |
| 安全/隐私 | 保留 secret detection 与 `no_op`/`defer` 规则、suppression/forget 规则 | 安全样本 100%（三轮），无意义提案 0% |
| 不同地区/长会话延迟 | 输入缩短降低 prefill；输出略短 | 平均延迟 ~2.8s→~2.5s（见 A/B） |

## 复现

```bash
# 确定性组成测量（无网络）
cargo test -p leveler-app --lib mindspace::organizer_eval::organizer_prompt_cost_composition_measurement -- --nocapture

# 确定性 124 样本 gate
cargo test -p leveler-app --lib mindspace::organizer_eval::deterministic_corpus_gate_evaluation -- --nocapture

# 真实 Provider 124×2 A/B（三论，消耗 DeepSeek tokens）
cargo test -p leveler-app --lib mindspace::organizer_eval::real_provider_organizer_ab_evaluation -- --ignored --nocapture --test-threads=1
```
