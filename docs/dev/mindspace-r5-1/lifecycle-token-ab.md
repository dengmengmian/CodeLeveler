# 全任务生命周期 Token A/B（真实 Provider，R5.1）

## 结论

在最终候选源码（recall fallback 修复后）上，使用真实 DeepSeek `deepseek/deepseek-flash`（`DEEPSEEK_API_KEY` via `api_key_env`）、隔离 HOME/工作区/Provider 账本，执行 **3 种模式 × 7 个任务 = 21 个真实回合** 的 A/B：

- **Legacy Memory 与 MindSpace 均达到 4/4 记忆/编码正确**（2 次建立、2 次跨会话召回、1 次更新后召回、2 个隐藏验收编码任务）；Disabled 对照 0/2 召回、2/2 编码（符合预期无记忆）。
- **MindSpace 相对 Legacy**：总 Token **−18.63%**（200,743 → 163,340）、新输入 Fresh Input **−34.17%**（119,170 → 78,451）、输出 **−13.65%**（7,589 → 6,553）、reasoning **−40.48%**、账本计费 **−18.46%**（$0.028937 → $0.023595）；总请求数相同（30 vs 30）。
- 记录到的召回延迟与工具调用：MindSpace 外部召回回合工具调用 1/1 次 vs Legacy 2/2 次（部分回合模型仍做工作区核对）；所有回答均未通过读取 Vault/State/Session DB 绕过（隔离工作区/主目录后工具轨迹检查）。
- **范围说明**：用户要求的完整 **100 对话 / 10 编码任务** 矩阵未在本轮运行（**NOT_RUN / PARTIAL**）；本文件只报告可复现的 7 任务烟雾级 A/B，不把它伪装成全量矩阵。

## 方法与证据

- 测试：`products/codeleveler/leveler-app/tests/mindspace_lifecycle_ab.rs`（`#[ignore]` 真实 Provider；不会在普通测试中烧 token）。
- 运行：`R51_LIFECYCLE_OUT=.../evidence/lifecycle/lifecycle-ab.json target/debug/deps/mindspace_lifecycle_ab-... lifecycle_ab_real_provider --ignored --nocapture --test-threads=1`。
- 隔离：每个模式独立临时 HOME/Vault/State/Provider DB；工作区位于独立 `target/tmp` 临时目录（与 HOME/State 不同根，避免模型从 `..` 读到 Vault/state/session DB）；每任务 `reset_workspace` 回到模板；每个任务新 Session。
- 模式：
  - `disabled`：`[memory].rollout="off"`，无 MindSpace（对照）。
  - `legacy`：`[memory].rollout="active"`（capture + 手动 `/dream`，因 legacy auto dream 阈值 20 pending，7 任务仅 1–2 observation，使用产品显式手动 dream 路径 `RunMemoryDream{batch:false}`）。
  - `mindspace`：`[mindspace].enabled=true`，`auto_capture/auto_dream=true`，`dream_min_pending=1`，真实 Organizer/Dream + 自动 commit lease；proposal 经审批中心同等的 `decide_proposal + commit_proposal` 提交。
- 语言：`lang="zh"`（与中文提示一致，真实 Desktop 使用 zh；早期英文配置下中文查询词法召回失败见“发现与修复”）。
- 账本：读取 `model_requests` 的 lane 聚合（`leveler-storage::ModelRequestRepository::summarize_usage`），包含 `round`、`memory_capture`、`memory_dream`。
- 最终证据：`evidence/lifecycle/lifecycle-ab.json`、`lifecycle-ab-run.log`；修复前对照保留为 `lifecycle-ab-prefix-english-config.json`，调试档案 `lifecycle-ab-mindspace-debug.json`。

## 结算数据（最终运行，suffix 014158）

| 模式 | 正确（召回/更新/编码1/编码2） | 请求 | 输入 | Cached | Fresh Input | 输出 | Reasoning | 总 Token | 成本 USD |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Disabled（无记忆对照） | 0/2, 0/1, 1/1, 1/1 | 34 | 401,905 | 282,624 | 119,281 | 7,606 | 3,865 | 409,511 | 0.057937 |
| Legacy Memory | 2/2, 1/1, 1/1, 1/1 | 30 | 193,154 | 73,984 | 119,170 | 7,589 | 2,762 | 200,743 | 0.028937 |
| MindSpace | 2/2, 1/1, 1/1, 1/1 | 30 | 156,787 | 78,336 | 78,451 | 6,553 | 1,644 | 163,340 | 0.023595 |
| **MindSpace vs Legacy** | 同正确 | 0% | −18.83% | +5.88% | **−34.17%** | −13.65% | −40.48% | **−18.63%** | **−18.46%** |

Lanes（最终运行）：

| 模式 / lane | 请求 | 输入 | 输出 | Cached | 成本 micros |
| --- | ---: | ---: | ---: | ---: | ---: |
| Disabled round | 34 | 401,905 | 7,606 | 282,624 | 57,937 |
| Legacy memory_capture | 7 | 9,776 | 1,796 | 2,560 | 1,857 |
| Legacy memory_dream | 3 | 6,364 | 673 | 1,280 | 1,070 |
| Legacy round | 20 | 177,014 | 5,120 | 70,144 | 26,010 |
| MindSpace memory_capture | 7 | 8,546 | 2,035 | 3,072 | 1,751 |
| MindSpace memory_dream | 7 | 16,243 | 1,080 | 7,168 | 2,555 |
| MindSpace round | 16 | 131,998 | 3,438 | 68,096 | 19,289 |

## 任务级摘要

| 任务 | Disabled（请求/输入/输出） | Legacy（请求/输入/输出） | MindSpace（请求/输入/输出） |
| --- | --- | --- | --- |
| establish_release | 1 / 7,619 / 95 | 4 / 19,474 / 932 | 3 / 10,462 / 483 |
| establish_ledger | 1 / 7,613 / 66 | 3 / 10,611 / 522 | 3 / 10,769 / 428 |
| recall_both | 6 / 54,232 / 1,338（未召回） | 3 / 17,812 / 662（正确） | 4 / 20,176 / 1,343（正确） |
| update_release | 12 / 197,173 / 3,328 | 5 / 33,329 / 2,662 | 4 / 20,391 / 1,398 |
| recall_updated | 5 / 61,539 / 1,432（未召回） | 3 / 17,570 / 666（正确） | 4 / 19,397 / 621（正确） |
| coding_clamp | 4 / 32,378 / 534（PASS） | 5 / 36,551 / 883（PASS） | 6 / 36,549 / 1,070（PASS） |
| coding_sum_cents | 5 / 41,351 / 813（PASS） | 7 / 57,807 / 1,262（PASS） | 6 / 39,045 / 1,210（PASS） |

编码任务通过隐藏验收（Node 直接 import：`clamp(5,10,0)===10`、`clamp(-1,0,10)===0`、`clamp(20,0,10)===10`、`sumCents([1,2,3])===6`、`sumCents([])===0`）且 `node --test` 全通过。真实模型回答摘要见 JSON `answer` 字段。

## 发现与修复（真实测试暴露的问题）

1. **测试隔离与跨目录绕过**：早期测试把 HOME/Vault/State 与 workspace 放在同一父目录，模型在召回失败时从 `..` 直接读取 `../mindspace/vault/*.md` 与 `../state/sessions.db`（工具轨迹可见），导致“回答正确”不证明 recall 生效、Disabled 对照也能从旧 Session DB 读到代号。修复：HOME/Vault/State 放 OS 临时目录独立根，workspace 放 `target/tmp` 独立根；最终运行 Disabled 0/2 召回，工具轨迹无越界读取。
2. **Organizer 输出语言与召回语言不匹配**：早期 `lang="en"` 配置在中文任务下生成英文笔记，中文自然语言查询词法无法命中；最终采用与真实桌面验收一致的 `lang="zh"`。这同时暴露产品真实缺陷（见下）。
3. **自然语言中文查询 fallback 只取前 6 个 bigram**：`recall_with_fallback` 在 FTS AND 失败后仅取 token 前 6 个，查询前缀“本项目当前生效的…”占满 6 个后，后续主题词（发布/验收/代号）永远不被查询，导致中文自然语言问题无法召回已有中文笔记。修复 `products/codeleveler/leveler-app/src/mindspace/recall.rs`：新增 `recall_fallback_terms` 对全句 token 做有界均匀抽样（最多 24 个，覆盖整句而非前缀），单元/集成回归 `chinese_natural_language_query_recalls_topic_after_generic_prefix` 先红后绿；`mindspace_integration` 17/17 PASS。最终 lifecycle 两次 recall 均通过（工具调用减少，输入 token 降）。
4. **测试编译器/运行时**：大栈线程运行真实 Provider；Legacy auto-dream 阈值 20 需显式手动 dream；`settle_legacy` 不应把历史 `activity.kind="capturing"` 当作活动。

## 局限

- 仅 1 次最终运行（1 seed 任务集，单 Provider 模型，单 macOS 机器），不代表长期均值/方差；未跑 100 对话 / 10 编码全矩阵，也未覆盖多 Provider。
- Legacy 与 MindSpace 的 dream 触发频率不对称（测试配置：Legacy 手动 3 次，MindSpace 自动 7 次，因产品默认阈值不同）；这反映了真实配置差异，但做严格因果归因时应作为协变量。
- Disabled 生成 7 个 legacy 文件（`legacy_memory_files=7`）但未用于注入/召回（0/2 正确）；该计数来源属测试统计口径，未影响对照结论，记录在此不隐藏。
- 召回质量受词法检索限制：跨语言（中文查询对英文笔记）仍不是语义召回；产品不宣称多语言语义检索能力。详见 `remaining-gaps.md`。
