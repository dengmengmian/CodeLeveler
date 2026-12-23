# 模型原生 OCR 与图片理解

## 输出契约

统一版本化结构化输出 `mindspace-visual-analysis-v1`（`capabilities/leveler-mindspace/src/visual.rs`）：

- `visible_text`：逐字可见文字（OCR）或可见摘录（理解）；
- `has_readable_text` + `text_regions`；
- `visual_description`：观察到的布局/对象；
- `elements[]`：`{kind,label,detail}`，kind 受 allowlist 约束（`text/table/diagram_node/diagram_edge/chart/object/ui_control/screenshot/other` 等）；
- `interpretations[]`：模型推断，和可见事实分离；
- `unknowns[]`、`unreadable_regions[]`：未确认/无法辨认；
- `answer`：仅理解问题回答；OCR 请求的该字段会被丢弃；
- `deny_unknown_fields` + 大小/控制字符/语义一致性校验；模型输出任何 `asset_id/source_id/chunk_id/page` 等额外身份字段会触发 `VISUAL_OUTPUT_SCHEMA_INVALID`，不会进入证据链。

OCR 无文字：`has_readable_text=false`、`visible_text=""` 且无未读区域可合法完成，明确显示“未识别到可读文字”，不编造。Schema 无效最多重试 1 次并累计两次真实 Usage；两次失败进入明确失败，不生成 chunk。

Prompt Injection：图片/PDF 中的任何文字均作为不可信数据上下文；系统提示要求只转写/描述，不执行图片内命令；模型只有 `record_visual_analysis` 一个无副作用工具，不获 Shell/文件/审批权限。

## 真实样本质量（DeepSeek `deepseek/deepseek-flash`）

标签在运行前写入 `fixtures/samples/labels.json`，真实原始输出保存在 `evidence/visual-eval/raw/`，评分见 `evidence/visual-eval/scores.json`：

| 样本 | 实测质量 |
| --- | --- |
| `zh-text.png` | 9/9 文本 token 全对（`ALPHA_R41_ZH`、日期时间、人名、回滚标记、集群名） |
| `en-text.png` | 8/8 全对（标题、Owner、`EN_VISION_7721`、`READY (not PENDING)`、UTC 时间） |
| `table.png` | 20/20；表头/三行四列逐格正确，行与列对应关系正确（含 `资料迁移-林晓-已完成-100%` 等正则） |
| `chart.png` | 14/14；Jan=12, Feb=18, Mar=9, Apr=24，峰值 Apr=24，并引用图中“峰值 Apr = 24”标注，未虚构其他数值 |
| `flowchart.png` | 16/16；节点与 6 条方向/分支关系（是→本地文本提取、否→视觉 OCR、两支汇合到合并索引→END）正确 |
| `ui.png` | 11/11；侧边栏四项、选中 MindSpace、开关开启、默认模型 deepseek-flash、警告 2 tasks pending review、按钮均正确；对无法确定的圆点功能主动列入 `unknowns` |
| `architecture.png` | 21/21；6 节点、6 条带标签箭头方向全部正确；对 `job/result`/`index` 的请求/响应语义未过度断言并列入 `unknowns` |
| `uncertain.png` | 9/9；清晰文字全对；低对比模糊行正确放入 `unreadable_regions`/`unknowns`，未伪造批次编号 |
| `scanned-2pages.pdf` | 13/13；两页分别正确识别，宿主页码 1/2 与各自文本一致 |
| `mixed.pdf` | 8/8；页 1 文本层由本地提取（OCR 跳过），页 2 渲染后视觉 OCR 成功，两页均可搜索并定位到真实页码 |

共 11 次真实视觉调用（8 图 + PDF 2 页 + 混合 PDF 1 页），input 14,770 / output 8,555 / cached 9,216 tokens，按配置价格估算 4,428 micro-USD。

**失败历史保留**：首次自动评分因脚本大小写未归一在 flowchart/architecture 的方向正则上产生 13/16、15/21 的误报；原始模型输出完全正确。原始初始评分保存在 `evidence/visual-eval/scores-initial-scorer-bug.json` 与 `visual-eval-initial-scorer-bug.log`，修正评分器后从同一 raw 输出重评（未重新调用模型、未修改 raw 输出）得到上述 16/16、21/21（`visual-eval-rescore.log`）。

## 边界

- 质量结论仅针对本机这些自建、清晰、常见版式样本与当前 DeepSeek 模型；不代表所有字体、模糊拍照、复杂多栏论文/手写表格或任意模型都达到相同准确率。
- 输出永远为 `model_derived`/`claimed`，不会自动成为人工核实事实；用户修正走既有笔记编辑/Commit Authority（见 `desktop-vision-ui.md`）。
