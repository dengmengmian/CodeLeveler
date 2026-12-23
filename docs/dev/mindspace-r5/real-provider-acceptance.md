# 真实 Provider 验收（R5）

## 1. 真实模型路由

- Provider：DeepSeek OpenAI-compatible（`https://taotoken.net/api/v1`，`api_key_env = "DEEPSEEK_API_KEY"`，密钥来自环境，不落盘、不打印）；模型 `deepseek/deepseek-flash`（真实产品 CLI 场景）与 `deepseek/deepseek-flash`（视觉测试配置）；macOS arm64 debug 候选二进制。
- 其他 Provider（真实 Anthropic Messages 等）未用真实 key 测试：NOT_TESTED。

## 2. 真实产品 CLI + daemon 完整闭环（R5 扩展）

命令：`cargo test -p leveler-cli --test mindspace_real_product -- --ignored --nocapture --test-threads=1`（隔离 HOME/Vault/state/config；真实 daemon + 真实 `leveler` 二进制）。
证据：`evidence/real-product.log`（`test result: ok. 1 passed ... 29.21s`）。

| 阶段 | 真实结果 |
| --- | --- |
| 真实 Turn → 自动 Capture/Dream/Organizer Proposal | PASS（真实模型产出含 codename 的提案并被结算） |
| CLI 审批 + Commit Authority 写入 Vault | PASS（`proposals approve/commit`，英文系统目录、ASCII 文件名） |
| 新 Session 真实 Recall | PASS（新 Session 回答包含完整 codename；未创建 legacy `memory/`） |
| R5 真实 Usage 账本按 lane 拆分 | `R5_REAL_USAGE_LANES`（见 `token-and-cost-analysis.md`）：round 3 calls / 22,748 in / 974 out；memory_capture 1 call / 948 in / 231 out；memory_dream 1 call / 3,138 in / 189 out；全部 `unmeasured=0`、`failed=0` |
| R5 一致备份/校验/恢复真实知识 | PASS：`R5_REAL_BACKUP_ID=bk_1797996434_6880ce4f1e91`；新目标 restore_preflight ok → restore → reconcile → Recall 命中真实 codename；恢复节点数等于原 Space |
| R5 Cutover rollback → re-apply | PASS：CLI `cutover rollback` status=`rolled_back`，Vault/state 保留、未创建 legacy memory；`cutover apply` status=`applied`；`cutover status` backend=`mindspace` |

说明：这是有界单场景真实运行，不是多日长期 Dogfood；完整真实 token/费用：该测试配置无 pricing，账本 cost=`None`（不伪造金额）；未与 Provider 账单对账。

## 3. 真实视觉/OCR/理解复跑（R4.1 回归，R5 候选）

命令：`cargo test -p leveler-app --test mindspace_visual_real_provider -- --ignored --nocapture --test-threads=1`
证据：`evidence/real-visual.log`（`ok`, `1 passed`, `16.33s`）。

| 场景 | 状态 | 真实 Usage（input/output/cached/total） | 估算费用 micro-USD | latency | 结果 |
| --- | --- | --- | ---: | ---: | --- |
| 图片 OCR（`text-zh-p1.png`） | completed, model_derived | 1091 / 276 / 768 / 1367 | 228 | 3794 ms | `visible_text = "部署手册 第一页 部署窗口 ALPHA_R4_PDF 在 2026 年生效"` |
| 扫描 PDF OCR（`scan-zh-p1.pdf` p1） | completed, page=1 | 1773 / 275 / 1536 / 2048 | 323 | 3448 ms | 同上文本，页码 1，来源/模型派生 |
| 图片理解（understand + 问题） | completed | 1126 / 614 / 768 / 1740 | 327 | 5039 ms | 描述/回答均依据可见文字，无编造图表 |

- 合计 3 次真实调用 / 5,155 tokens / 估算 878 micro-USD（价格估算非账单）。
- 模型派生来源、页码/原件 hash、搜索/Recall/Organizer/Forget 同一路径；失败历史：首次 R5 复跑新增的真实测试断言因测试进程解析 ambient HOME 导致 ledgers 路径错误（产品成功，测试定位 bug），改用 `Layout::ephemeral(..., env.home)` 后 PASS；保留该失败记录。

## 4. 未覆盖

- 真实 Anthropic/其他 Provider 线路；真实 Provider 429/断连/最终账单对账；图像 Prompt Injection 对抗样本；超大文件真实压力；Windows/Linux；Desktop 真实 E2E 复跑（见 `real-desktop-acceptance.md`）。
