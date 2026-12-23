# R5 Final Token 成本与用量归因

## 结论

R5.1 的真实 Token A/B（Organizer 124×3 轮与 Lifecycle 3 模式×7 任务）建立在未在本轮改变的 Prompt/Schema/Organizer/Recall/Commit 逻辑上，作为 **INHERITED（代码未变）** 证据继承。本轮重新验证 Token 账本归因、Desktop 用量展示、真实 Provider 最小样本成本口径与 Enter/Exit/Restore 不引入额外模型请求；未重复昂贵的完整 A/B。所有金额仅在已计价请求存在时显示，未知不为 0。

## 1. 继承的 R5.1 真实 A/B

来源：`docs/dev/mindspace-r5-1/organizer-ab-results.md`、`lifecycle-token-ab.md`、`evidence/organizer/`、`evidence/lifecycle/`。

### Organizer（124 样本 × 3 轮，DeepSeek `deepseek/deepseek-flash`）

| 指标 | 基线中位 | 候选中位 | 变化 |
| --- | ---: | ---: | ---: |
| Total Token | 385,727 | **266,393** | **−30.94%** |
| Fresh Input | 78,533* | **25,879** | **−67.05%** |
| Cached Input | 285,696* | 220,416 | −22.85%* |
| Output Token | 21,983 | 18,451 | −16.07% |
| 精确决策质量 | 91.1% | **97.6%** | +6.5 pp |
| Safety | 100% | 100% | 持平 |
| 平均延迟 | 2,840 ms | 2,590 ms | −8.8% |
| 单条有效知识变更成本 | — | **≥30% 降低**（同正确决策量下 total −30.94%，准确率上升） | 目标 ≥25% PASS |

\* Fresh/Cached 基线来自历史单轮插桩；total 中位基于三轮真实请求日志。

### 全任务生命周期（3 模式 × 7 任务，真实 DeepSeek）

| 模式 | 召回/更新/编码 | 请求 | Fresh Input | Output | Reasoning | Total Token | 成本 USD |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Disabled（对照） | 0/2, 0/1, 1/1, 1/1 | 34 | 119,281 | 7,606 | 3,865 | 409,511 | 0.057937 |
| Legacy Memory | 2/2, 1/1, 1/1, 1/1 | 30 | 119,170 | 7,589 | 2,762 | 200,743 | 0.028937 |
| MindSpace | 2/2, 1/1, 1/1, 1/1 | 30 | 78,451 | 6,553 | 1,644 | 163,340 | 0.023595 |
| **MindSpace vs Legacy** | 同正确 | 0% | **−34.17%** | −13.65% | −40.48% | **−18.63%** | **−18.46%** |

Lanes（最终运行）：Disabled round 34 请求；Legacy `memory_capture` 7 + `memory_dream` 3 + `round` 20；MindSpace `memory_capture` 7 + `memory_dream` 7 + `round` 16。完整 100 对话/10 编码矩阵 **NOT_RUN**（不冒充完成）。

## 2. 本轮重新验证

### 2.1 账本归因与展示

- 账本权威：`domains/coding/leveler-storage`/`runtime/leveler-runtime-storage` 的 `model_requests` 表；`summarize_usage(since, until)` 只读聚合 `kind/provider/model` Token、Cached/Fresh、Reasoning、priced_requests、cost_usd_micros、retry、latency；不输出 prompt/response 正文。
- 时间过滤：RFC3339 解析归一化 UTC；`since < until` 校验；无计价请求 `cost_usd_micros=None`，UI 显示未知，不伪造 0。
- 本轮测试：`test-storage.log`（287 PASS，含 `summarize_usage_filters_window_and_groups_provider_and_model` 等）、`mindspace_r51_maintenance::maintenance_commands_backup_restore_cutover_and_usage`（total/lanes/provider/model 断言、空账本不创建 DB）、CLI `usage_command_reports_empty_ledger_without_creating_workspace_database`。
- 真实 Desktop R51 Usage 页（`evidence/desktop-real/r51-real-evidence.json`）：
  - 请求 12，Input 76,401，Fresh Input 26,225，Output 3,318，Cached 50,176，Reasoning 1,454；失败/未计量 0/0；重试 0；累计 latency 42,570 ms；Priced 12；费用估算 $0.0115（11,534 micro-USD）。
  - Lane：`memory_capture` 2 请求（2,545 in / 677 out / 1,024 cached / $0.0005）；`memory_dream` 2（4,498 / 378 / 3,584 / $0.0007）；`round` 8（69,358 / 2,263 / 45,568 / 1,454 reasoning / $0.0103）。
  - Provider `deepseek` 与 Model `deepseek-flash` 聚合一致；切换“今天”范围触发重查；费用说明明确为配置定价估算而非账单。
  - 对比 R5.1 历史 12 请求 / 74,279 input / 2,058 output / 20,224 cached / 54,055 fresh / $0.0109：本次真实 turn 响应更长/缓存比例不同但统计口径一致（请求数、lane 数、Provider/Model 键一致），非代码回归。

### 2.2 真实 Provider 最小冒烟

`evidence/gates/test-organizer-real-provider-smoke.log`（4 samples）：Input 7,859、Output 613、Cached 7,168、Fresh 691；平均延迟 3,263 ms；Exact 100%、Gate errors 0。仅作为当前 Provider 可用性与账本统计口径冒烟，不代替完整 A/B。

### 2.3 本轮行为变更不增加隐性成本

- Restore/Cutover/Backup/Forget 是本地操作，不调用模型；新增 journal/锁/校验不产生 Provider 请求。
- 路由修复（fail-closed `/remember`、Legacy 命令拒绝、Capture wakeup）只减少错误后端写入/丢失工作，不更改 MindSpace Capture/Dream prompt、模型选择或 token 预算；真实 Desktop R51/R3/R4/R4.1 的账本仍由同一 `model_requests` ledger 统计。
- 未配置定价的 Provider/模型保持 `cost_usd_micros=None` / UI “未知”；不改变既有成本计算口径。

## 证据

- 本轮：`evidence/gates/test-organizer-prompt-cost.log`、`test-organizer-real-provider-smoke.log`、`test-storage.log`、`test-app-mindspace.log`、`evidence/desktop-real/r51-real-evidence.json`、CLI `mindspace_r5_commands`。
- 继承：`docs/dev/mindspace-r5-1/organizer-ab-results.md`、`token/成本` 报告、`evidence/organizer/`、`evidence/lifecycle/`。

## 未验证 / 边界

- 完整 100 对话 / 10 编码任务矩阵 **NOT_RUN**；单模型（DeepSeek `deepseek/deepseek-flash`）、单次最终采样；未覆盖其他 Provider/模型与长期缓存行为。
- 费用仅为配置定价估算，不是 Provider 实际账单；未测缓存折扣/分层计费实际账单核对。
- 生产环境长期用量增长/账本规模未做容量压测（Phase 6 暂缓）。