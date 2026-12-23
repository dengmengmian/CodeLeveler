# R5 Token 与成本测量

## 1. 测量基础（唯一真相源）

- Provider Usage 账本：`model_requests`（`ModelRequestRecord` / `ModelCallKind`）；本轮新增只读聚合 `ModelRequestRepository::summarize_by_kind()` 与 CLI `leveler mindspace usage [--json]`，从同一账本按 lane 汇总 requests、unmeasured/failed/priced、input/output、cached（input 子集）、reasoning（output 子集）、cost_usd_micros（仅 priced 行）、retries、latency。未用估算替代 Provider 实际 Usage；无 pricing 配置时 cost 为 `None` 而不是 0。
- 账本语义测试：`leveler-runtime-storage` `summarize_by_kind_separates_lanes_and_usage_measurement` PASS（区分 round/memory_capture/mindspace_visual；无 usage 行计 unmeasured；priced/cached/reasoning 缺失保持 None）。
- lane 区分能力：`round`（Agent 正常轮次）、`compaction`/`prompt_suggestion`/`away_summary`/`semantic_recap`/`side_question`/`advisory`；`memory_capture`（Legacy/共享 Capture 抽取）；`memory_dream`（Legacy/MindSpace Dream+Organizer 计划）；`mindspace_visual`（R4.1 视觉/OCR/理解请求）；`mindspace_asset_proposal`（资产证据 Organizer）。**限制**：`memory_dream` 同时承载 Legacy Dream 与 MindSpace Organizer，账本未进一步拆分二者；视觉 OCR/理解/扫描 PDF 共用 `mindspace_visual`，逐分析类型用量可从 `asset_visual_analyses.usage`（包含 requests/input/output/cached/total/estimated_cost/latency）查看。

## 2. R5 真实 Provider 实测（CLI 真实产品场景）

命令：`cargo test -p leveler-cli --test mindspace_real_product -- --ignored --nocapture --test-threads=1`（真实 DeepSeek `deepseek/deepseek-flash`，隔离 HOME/daemon/CLI）。证据：`evidence/real-product.log`（`R5_REAL_USAGE_LANES=...`）。

| Lane | calls | input | output | cached input | reasoning | latency 合计 | cost |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| `round`（真实 Agent 轮次/新 Session Recall） | 3 | 22,748 | 974 | 10,240 | 820 | 15,215 ms | None（该测试配置未设 pricing） |
| `memory_capture`（后台 Capture 抽取） | 1 | 948 | 231 | 512 | 0 | 2,863 ms | None |
| `memory_dream`（后台 Dream/Organizer 计划） | 1 | 3,138 | 189 | 2,304 | 0 | 2,755 ms | None |

- **Agent vs Memory 拆分**：Agent 主轮次 3 calls / 23,722 total tokens（22,748 in + 974 out）；后台记忆 2 calls / 4,506 total tokens（capture 1,179 + dream 3,327）。后台记忆调用数 = Agent round 的 67%，后台 Token = Agent round Token 的 19.0%。这是**一次真实“记住事实→提案→CLI 提交→新 Session Recall”场景**的观测，不是所有 Coding Task 的固定比例。
- 本场景后台成本发生在 turn 后的自动 Capture/Dream（测试配置 `auto_capture=true`、`auto_dream=true`、`dream_min_pending=1`）；默认产品 `dream_min_pending=20` 会按待处理 Observation 聚批，Dream 摊薄会不同。
- 同一真实运行还完成了：CLI 审批/提交、新 Session Recall 真实回答命中 codename、备份/恢复真实已提交知识并 Recall、rollback→re-apply cutover；均未创建 legacy memory 文件。
- 真实成本：该测试配置未提供模型定价，`cost_usd_micros=None`；不估算为假金额。Provider 账单逐笔对账未做。

## 3. R4.1 视觉真实 Provider 复跑（本轮）

见 `evidence/real-visual.log`（本轮 R5 重跑 `mindspace_visual_real_provider`，真实图片 OCR/扫描 PDF OCR/理解）。每分析真实 Usage/估算费用写入 `asset_visual_analyses.usage`；具体数字见 `real-provider-acceptance.md`。费用仅为配置价格估算，非 Provider 账单。

## 4. Organizer 成本基线（继承 + 本轮观测）

- 继承 R2+ 124 样本真实 A/B（`docs/dev/mindspace-r2-organizer/real-provider-evaluation.md`，未在本轮重跑）：
  - R2+ Organizer：124 样本 384,216 total tokens（input 362,431 / output 21,785；平均 2,922.8 in / 175.7 out），平均延迟 2,966.6ms，最大 31,321ms；
  - 旧 R2 Dream：139,941 total tokens（input 123,389 / output 16,552），平均延迟 2,495.7ms；
  - 增幅 +244,275 tokens（+174.6%），平均延迟 +470.9ms（1.19×）；质量/安全提升（精确决策 96.0% vs 90.3%，安全 100% vs 87.5%，无意义提案 0% vs 18.4%）但两者知识质量不等价，不能当作“质量不变下的纯成本”。
- R5 本轮真实实测：1 次 `memory_dream`（Dream/Organizer 计划）调用 input 3,138（cached 2,304）/ output 189 / total 3,327；具体候选已有知识数、Relation 数、Prompt 字节数、有效/无效 Proposal 比例、每条成功知识的 Token 成本**未在本轮新增埋点测量**（历史 124 样本 A/B 才有完整统计）。
- R5 不重写 Organizer Prompt/分类算法/质量门，不宣称 Token 已优化；若后续要降本需单独立项并测质量回归。

## 5. 100 次普通对话 / 10 次典型 Coding Task 的额外调用与 Token

- **已测量**：本轮真实场景单次会话结算对应的后台 2 次调用 / 4,506 tokens（capture 1,179 + dream 3,327）。
- **未测量**：没有执行 100 次普通对话或 10 次 Coding Task 的真实 Provider 长期 A/B（`Disabled` vs `Legacy Memory` vs `MindSpace` 同任务/同预算）。因此不给伪造的“实际总数”。
- **明确条件化估算（非实测）**：额外调用来自每次结算轮次范围的 Capture（≤1 次/范围）+ 达到 `dream_min_pending` 阈值的 Dream（默认 20）；每次调用 Token 取决于会话片段/待处理 Observation 数量与模型上下文，不能从单次样本线性外推。`Disabled` 为 0 次后台记忆调用；`Legacy Memory` 使用相同 Capture/Dream lane（`memory_capture`/`memory_dream`）；MindSpace 使用同一 CaptureStore + Dream/Organizer（另有 `mindspace_asset_proposal`/`mindspace_visual` 仅资产操作）。A/B 因成本测量缺口标为 PARTIAL，不宣称三模式同质量成本结论。

## 6. 明确缺口（Gate 依据）

- `TOKEN_ACCOUNTING = PASS`（真实 Provider 账本按 lane 聚合、CLI 可查询、单测验证）。
- `TOKEN_COST_BASELINE = PARTIAL`（R5 真实单场景 + R4/R4.1 基线存在；缺三模式同任务长样本 A/B 与账单对账；真实产品测试无 pricing 导致 cost=None）。
- `AGENT_VS_MEMORY_COST_SPLIT = PASS`（本轮真实账本 round 3 calls/23,722 tokens vs capture+dream 2 calls/4,506 tokens 可分）。
- `ORGANIZER_COST_MEASUREMENT = FAIL（完整 remeasure 未闭环；已有历史 124 样本基线与 R5 单次真实 Dream 用量，缺候选数/Prompt 大小/有效提案率/每条成功知识成本的新轮测量）`。
