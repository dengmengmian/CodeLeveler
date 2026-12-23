# 真实 Provider 视觉评测（模型原生 OCR / 理解质量）

## 配置

- 真实配置：本机 DeepSeek OpenAI-compatible 网关（`DEEPSEEK_API_KEY` 从环境读取，不写入日志/文件）；模型 `deepseek/deepseek-flash`（model_id `deepseek-flash`，`vision=true`，已配置价格）。
- 真实路径：真实构建的 `leveler` 二进制 CLI → 真实 MindSpace 持久化/渲染/压缩 → 真实 `ProviderRegistry` 多模态请求 → Schema 校验/证据链/索引；样本全部自建于 `fixtures/samples/`（生成器 `generate_visual_samples.swift`，SHA-256 见 `samples/manifest.json`），无用户私有数据。

## 方法

1. 在调用模型前为 10 个样本编写标签与评分规则：`fixtures/samples/labels.json`（逐 token、逐行正则、方向关系、峰值依据、未知标记、host 页码/跳过页、混合 PDF 搜索）。
2. 运行 `fixtures/evaluate_visual_samples.py`（真实 CLI + 真实 Provider），每个样本保存完整原始输出到 `evidence/visual-eval/raw/*.json`；评分结果 `evidence/visual-eval/scores.json`，失败记录不删除。
3. 评分不是“Schema 合法即通过”：同时核对文字 token、表格逐行关联、图表数值/峰值、流程图箭头方向、架构图六条边方向、UI 元素、模糊信息未伪造、PDF 页码/文本层跳过、搜索命中。

## 结果

| 样本 | 检查数 | 结果 | 说明 |
| --- | --- | --- | --- |
| `zh-text.png` | 9/9 | PASS | 中文文字、日期、代号、人名全对 |
| `en-text.png` | 8/8 | PASS | 英文文字/状态/UTC 时间全对 |
| `table.png` | 20/20 | PASS | 表头+3 行×4 列及行关联全部正确 |
| `chart.png` | 14/14 | PASS | 四个月数值与峰值均源自图中标注 |
| `flowchart.png` | 16/16 | PASS | 节点+是/否分支+汇合+方向全部正确 |
| `ui.png` | 11/11 | PASS | 设置页、侧边栏/选中项、开关、模型、警告、按钮正确；未知项主动标记 |
| `architecture.png` | 21/21 | PASS | 6 节点 + 6 条有向边及标注正确；解释性语义列入 unknowns |
| `uncertain.png` | 9/9 | PASS | 清晰文字正确，低对比模糊行明确标记 `unknowns`/`unreadable_regions`，未伪造批次 |
| `scanned-2pages.pdf` | 13/13 | PASS | 两页 OCR 正确，宿主页码 1/2 与来源匹配 |
| `mixed.pdf` | 8/8 | PASS | 页 1 文本层跳过视觉，页 2 扫描页 OCR；两页可搜索且页码/来源正确 |

真实用量合计（11 次视觉调用）：input 14,770 / output 8,555 / cached 9,216 / total 23,325 tokens；估算 4,428 micro-USD（非账单）。
另：R4.1 原有真实 provider 测试 `mindspace_visual_real_provider`（图片 OCR、扫描 PDF OCR、理解+问题）3 次调用 1392/2038/1720 tokens，估算 235/320/321 micro-USD。

## 失败历史与评分修正

- 初始自动评分器对 flowchart/architecture 的 `direction` 正则未同时 lower-case 输入文本，导致 `START/END/视觉OCR/Clients` 大小写不匹配，初始结果为 flowchart 13/16、architecture 15/21（`scores-initial-scorer-bug.json`、`visual-eval-initial-scorer-bug.log` 保留）。
- 人工检查原始模型输出确认内容完全正确后，只修正评分器大小写归一，使用同一批 raw 输出重评（`LEVELER_R41_EVAL_RESCORE=1`，未重新调用模型、未修改 raw），结果 16/16 与 21/21（`visual-eval-rescore.log`）。
- 此外 `zh-text.png` 早期曾因 `sips` 透明背景渲染被模型看成全黑，产品修复为视觉预处理白底合成后复测通过；该修复已保留并测试。

## 局限

- 只验证当前机器/当前 DeepSeek 路由；未用真实 Anthropic/Gemini 凭据。真实模型输出质量受 Provider/模型版本影响；本表是当次观测，不保证所有模型/复杂模糊样本达到相同分数。
- 未与 Provider 账单对账；估算费用非最终账单。
- 未测原生 PDF 多模态直传、超大文件压力、手写/低质量拍照等更广样本分布。
