# 工具契约与模型效率（R4-G）

- 工具面仍精确为 **3 个**原生工具：`browser_tab`、`browser_act`、`browser_inspect`；无新工具、无 profile 模型工具、无环境 Router、无自然语言控制流。
- `browser_tab` 可选 `environment`（仅 Host-issued id，路径/非法字符串拒绝）用于选择/切换环境；`browser_act`/`browser_inspect` **无** `environment` 参数，schema 严格 `deny_unknown_fields`，作用于 active environment。
- 结构化结果保留 `effect: dispatched (page result not confirmed; verify with snapshot/inspect)`、`outcome: not_sent/unknown/dispatched` 与 `[EXTERNAL DATA …]` trust marker；不把 dispatched 当业务完成。

## 1. 参数摩擦复现与最小修复

| 阶段 | 试验 | 结果 |
| --- | --- | --- |
| 改前（R3 基线工具描述，最终候选 f564963b 之前相同 schema/旧 description） | 同模型 GLM `glm-5.3-taotoken`，同一 prompt/环境，3 次独立 trial | 2/3 trial 各把 `environment` 传给 `browser_act` → 严格 schema 拒绝 `Additional properties are not allowed ('environment' was unexpected)`；trial 1/3 还在 snapshot 等非选择调用反复携带 `environment`（2/3 次）；3/3 最终业务成功（alpha/beta 各保存 1 次，2 launches/0 残留）；wall 25.66/30.22/32.85s |
| 修复内容 | 仅修改 3 个工具 description：`environment` 仅 `browser_tab`；配合 `navigate` 打开环境后省略，后续调用沿用 active；`browser_act`/`browser_inspect` 无该参数并作用于 active environment | schema 未放宽、字段未新增/删除、无关键词自动纠错、无自动环境推断 |
| 改后（最终候选 `f564963b`） | 同一模型/任务/prompt，3 次独立 trial（最终二进制） | **3/3 无 tool error**，`browser_act` 携带 environment = **0**，非 navigate 携带 environment = **0**；alpha/beta 各保存 1 次，2 launches/0 残留，False Completion 0；wall 18.59/19.24/28.94s（均值 22.25 vs 改前 29.58） |
| Schema token | 运行日志 `tool_surface_changed` | 初始 2996 不变；Browser 增量 1005 → **1119 tokens（+114，+11.3%）**；默认+browser 合计 4001→4115；相对 R3-B0 原始 904，增量主要来自 environment 语义 + 澄清（未超过参考 1005 的硬约束不存在） |

说明：只做描述澄清，未加入“先在每个任务重复输出环境列表/固定工具顺序/强制流程”等 prompt 洪泛，也未削弱模型自主权。改后 3 样本与改前 3 样本为同机同模型同任务，不宣称统计显著性；稳定摩擦已消除。schema 严格拒绝未知参数仍是安全属性，未弱化。证据：`evidence/provider/contract-environment-before-after.json`、`evidence/provider/schema-tokens.json`、`evidence/provider/deepseek-matrix.json`（DeepSeek 2 env trials env_act=0，无错误；T05 Shop、多 Agent 也通过）。

## 2. 其他描述/结果审查

- `browser_tab`、`browser_act`、`browser_inspect` 的工具级测试：12 项（network scope/refusal/metadata guard/cancel/description/path environment refusal）通过；描述新增测试 `browser_descriptions_clarify_environment_parameter_scope` 先红后绿。
- 无工具调用次数强制、无环境列表重复注入；GLM 长任务/多 Agent 自然 tool 选择（T09：无 prompt 工具提示时模型自主 `capability enable browser` + 5 browser calls；`tool_sequence` 记录）。
- DeepSeek：4 任务（2 env trials、T05 5 步 Shop、多 Agent 2 子）全 0 error/业务通过；说明描述澄清对不同模型均无回归。
- 结果层：`browser_inspect` console/pageerror/network 在真实 CFT/Brave 通过；Safari 静态契约明确 Unsupported；不支持的 upload 无专门动作，不伪造。

## 3. 证据

- 改前/改后：`evidence/provider/contract-environment-before-after.json`（改前字段由运行输出抄录，改后原始 JSON 含 tool_calls/monitor/usage）。
- tokens：`evidence/provider/schema-tokens.json`（含原始日志去 ANSI）。
- 真实模型：`evidence/provider/deepseek-matrix.json`；业务/多 Agent 表见对应文档。
