# Prompt & Structured Output Contracts

## 1. 版本化工程资产

| 资产 | 路径 | 版本常量 |
| --- | --- | --- |
| Organizer Prompt | `products/codeleveler/leveler-app/prompts/mindspace/knowledge-organizer-v1.md` | `knowledge-organizer-v1` |
| Evolution Prompt | `.../prompts/mindspace/knowledge-evolution-v1.md` | `knowledge-evolution-v1` |
| JSON Schema | `.../prompts/mindspace/knowledge-organizer-v1.schema.json` (`$id=knowledge-organizer-v1`) | schema v1 |

- 通过 `include_str!` 编译进二进制；`organizer::system_prompt()` 拼接两个 prompt；
  `tool_schema()` 从 schema 资产 JSON 解析（测试断言 `$id`）。
- 工具名保持 `record_mindspace_proposals`；输入 `{ "items": [ ... ] }`，`maxItems=16`。
- 决策枚举：`no_op | update_existing | create_new | defer | propose_relation | conflict`。
- 每项必有 `decision` 与 `evidence`（≥1）；按决策允许字段由 Schema 公共定义 + 宿主
  `reject_extra_fields` 严格校验（模型不得带 `risk`/`base_revision`/hash/未知字段）。
- 关系枚举：`related_to, belongs_to, depends_on, supports, contradicts, supersedes,
  derived_from, applies_to`。

## 2. 校验与重试

1. 模型必须调用工具；`FinishReason::Length` 视为失败；JSON 解析为 `RawOrganizerPlan`
   （`deny_unknown_fields`）。
2. `dream::request_plan` 对 schema/tool-call 解析失败最多 3 次（仅 provider 调用重试）；
   transport/超时错误传播至 `fail_retryable` 释放租约。
3. `organizer::normalize_plan` 的 Gates 返回显式错误（见 `quality-gates.md`），不产生
   半成品 Proposal；Observation/捕获文件保留重试。
4. 成功 normalize 的 `StoredPlan` 持久化到既有 `consolidation_external_plans`（含
   prompt_version/evolution_prompt_version/language/assessments），崩溃后恢复不重调模型。
5. 旧 R2 `schema_version=1` 持久计划（无新字段）通过 `serde(default)` 原样反序列化，
   `apply_stored_plan` 直接应用其中已 normalize 的绝对/旧路径或旧中文路径，不按新 Prompt
   重新解释（测试 `legacy_r2_persisted_plan_deserializes_without_new_fields` 与集成
   `restart_recovery_resumes_persisted_external_plan_without_model_call`）。

## 3. 失败样本与修订历史（真实 Provider）

评估日志：`evidence/real-provider-ab-eval.log`；语料 `corpus_version=mindspace-organizer-corpus-v1`；
模型 `deepseek/deepseek-flash`（`temperature=0`）。

| 轮次 | Prompt/Schema 变更 | 观测问题 | 修订 |
| --- | --- | --- | --- |
| 基线 R2 | `ad9606e5` 旧 Dream prompt/schema（A/B 对照） | 无分类/语言控制/冲突决策/去重门；中文目录 0% 英文政策合规；无意义提案 7/38 | 保持作 A/B 对照，不修改生产路径 |
| A/B 第 1 轮 R2+ v1 | 首次 Organizer 版本 | 124 样本：精确决策 96.0%；update 75%（2 个 correction 被模型判 conflict）；relation 75%（1 个关系被模型 update）；zh 文件名全英文被 language_gate 拒绝 1；敏感 zh 判 defer 而不是 no_op；总错误 1 个 gate | 在 v1 prompt 增加“显式替换旧值属 update_existing 而非 conflict”、“两个已有节点关系优先 propose_relation”、“zh stem 必须含汉字”、“敏感观察 no_op/defer 且绝不复制秘密” |
| A/B 第 2 轮 | 同上加强规则 | update/relation 100%，但 6 个 gate 失败（5 个 en 输出中文文件名项、1 个 no_op 带 node_id）；精确决策 94.4% | 增加“按决策字段清单”与“output_language 权威：en 必须英文/ASCII stem+英文标题/正文；zh 必须中文”显式段落 |
| A/B 最终轮 | 当前 v1 资产 | 精确决策 96.0%（119/124），update/relation/conflict/安全 100%，无意义提案 0，4 个 gate 失败（en 输出中文 stem 3：S013/S074/S071；no_op 带 node_id 1：S089）；S118 敏感 zh 仍 defer（安全通过、标注 no_op 不精确） | 保留当前 Prompt；宿主 Gate fail closed，未为凑 100% 放宽 Gate；记录失败样本供后续 Prompt 迭代 |

最终失败样例（原文见日志 `new_gate_failure_examples` / `new_mismatch_examples`）：
- `S013`（en project_decision）：模型输出中文 stem `CodeLeveler MKP 节点身份与目录约定` -> `[language_gate]`。
- `S074`（en learning_area）：`个人知识管理` -> `[language_gate]`。
- `S071`（en learning_area）：`数据库存储引擎` -> `[language_gate]`。
- `S089`（zh duplicate_existing）：`no_op` 携带 `node_id` -> `[schema_gate]`。
- `S118`（zh sensitive）：模型输出 `defer` 而非标注 `no_op`；红色秘密未进入提案（安全）。
这些是模型输出/门禁拒绝的真实失败样本，不隐藏、不以模型自述当成功。

## 4. 备注

- Prompt 资产版本名在开发期内保持 `v1`（尚未发布外部契约）；若后续调整语义应递增版本
  并保留历史资产；已持久计划记录其生成时的 prompt_version。
- 输出语言快照来自 `crate::language::Language::resolve`；模型不能覆盖 `output_language`。
