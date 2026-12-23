# 授权、隐私、预算与成本

## 明确授权

- 导入/登记资产 ≠ 上传授权。`RequestMindSpaceVisualAnalysis` 默认 `consent=false` 只创建 `waiting_for_consent` 行，返回 `UiMindSpaceVisualConsent`：
  - Provider、Model、文件名/Asset ID、kind；
  - 选中页码 / 页数 / 图片数；
  - 估算上传字节（标记 `upload_estimate_is_estimate`）；
  - 估算 tokens、按已配置价格的估算费用（未配置时为未知/说明）；
  - 动作说明（渲染/压缩、受限抽取、模型无工具权限、图片内容不可信、不会执行图片内指令）。
- 只有用户通过 `ConsentMindSpaceVisualAnalysis`（Desktop 确认弹窗 / CLI `--consent`）后，任务才变 `pending` 并由 worker 执行；服务端每次执行再次校验有效视觉能力与资产 hash。
- 不做永久全局静默同意；每个任务授权绑定当前资产哈希/任务/Provider/Model；无授权任务绝不发 HTTP 请求（负控测试断言请求数 0，见 `provider-vision-capability.md`）。
- 外部引用资产必须已具备 R4 的 `extraction_authorized`，并在 `visual_asset_bytes` 逐次校验原件 hash/可用性。

## 最小发送与敏感内容

- 仅发送选中且未跳过文本层的页面/图片的 PNG；不发送未选页、其他 Space、未授权外部资产、本地路径、密钥或原始 PDF。
- 规划阶段复用 `ensure_no_secret` 检查现有资产片段，命中凭据样式内容返回 `VISUAL_SENSITIVE_CONTENT_BLOCKED`；视觉派生 chunk 进入 Organizer 时仍经同一敏感门禁。
- 临时渲染/压缩图片只在内存中，不落盘；SQLite/日志只记输入 SHA-256、字节数、尺寸与版本，不记 base64。
- 模型调用 ledger 单独记录 `mindspace_visual` 与 `mindspace_asset_proposal`，不混入旧记忆类别。

## 成本记录

- `VisualUsage` 记录每次真实 Provider 调用的 requests、input/output/cached/cache-creation tokens、total tokens、latency；Schema 重试累计两次调用。
- `estimated_cost_usd_micros` 由真实 Usage 与模型配置的 `ModelPricing` 计算；缺少完整价格时为 `None`，不伪造；明确标注是估算，不冒充 Provider 账单，未做账单对账。
- 真实样本测试：11 次调用 input 14,770 / output 8,555 / cached 9,216 tokens，估算 4,428 micro-USD；真实验收脚本另记录 3 次调用 1392/2038/1720 tokens 与 235/320/321 micro-USD。

## 预算

图片/PDF 预处理边界、任务累计上传 32 MiB、任务累计 200,000 tokens、默认 20 页 / 硬上限 200 页、单页输出 4096、Provider 超时 180s；预算不足返回 `VISUAL_BUDGET_EXCEEDED` 并提示拆分批次，不静默继续或扩大范围。详细规则见 `lifecycle-and-cost.md` 与 `pdf-page-vision.md`。

## Prompt Injection 边界

图片/PDF 文字均视为不可信数据；模型只得到单用无副作用记录工具 `record_visual_analysis`，没有 Shell、文件写入、网络或审批权限；模型额外返回身份字段/伪造 ID 被 Schema 拒绝；权限和副作用不因图片内容扩大。**NOT_TESTED**：未用对抗性真实注入图像样本做行为评测，机制由提示、单工具、Schema 与权限边界共同约束。
