# 任务生命周期、幂等、取消、恢复、授权、隐私与成本（R4.1.3 / R4.1.5 / R4.1.6）

## 1. 状态与持久化

新增 `state.sqlite` 表 `asset_visual_analyses`（与 R4 同库同 schema 版本，采用 `CREATE TABLE IF NOT EXISTS` 加性迁移；重复打开旧 R4 状态库自动具备该表），一个 `vsa_` 行表示一个 `(asset, hash, page_identity, kind, provider, model, prompt/schema/options/question)` 配置的一次运行：

| 状态 | 语义 |
| --- | --- |
| `waiting_for_consent` | 已规划但未授权发送外部请求；不持有/发送图片字节 |
| `pending` | 已授权、等待 worker（排队） |
| `running` | worker 已 claim（`attempt` 增加）；`request_dispatched=false` 时安全可恢复，`true` 表示已准备发/已发 Provider 请求 |
| `completed` | 输出通过验证并写入派生 chunk/source；保存真实 Usage/成本、输入 SHA/字节、索引状态 |
| `failed` | 明确失败（预处理/渲染/Schema/Provider 响应错误等），带稳定 `error_code` |
| `cancelled` | 在 Provider 请求发送前已取消（`request_dispatched=false`） |
| `unknown_remote_result` | 请求已发出后取消/超时/断连/进程退出，远端结果与计费未知；不会自动重放 |
| `interrupted` | 进程在发送前停止（如渲染/准备阶段）；带既有授权时可自动恢复为 `pending` |
| `skipped_text_layer` | 保留枚举语义（R4.1 实际在规划阶段跳过文本层页并反馈 `skipped_text_pages`，不为跳过页创建 Provider 行） |
| `superseded` | 后续 run 完成后的历史完成行，保留结果与 Usage 供审阅 |

进度/聚合（UI 显示）：由同一任务/资产的各行状态计算 `部分完成`（部分 completed + 部分 pending/failed 等）、`等待授权`、`分析中`、`完成`、`失败`、`已取消`、`结果未知`。

## 2. 幂等与去重

- `analysis_id = deterministic_id("vsa", "mkp-visual-analysis-v1", space+asset+hash+page_identity+kind+provider+model+prompt_version+schema_version+options_hash+question+run_index)`。
- `options_hash` 包含 kind、prompt version、渲染最大边 1600、图片预处理版本；模型、Prompt、Schema、处理参数变化都会形成新配置键。
- 重复请求：
  - 已有 `completed` 且 `reanalyze=false` → 复用，不产生 Provider 调用（返回 `unchanged`）。
  - 已有 `pending/running` → 复用/等待；`waiting_for_consent` 且本次 `consent=true` → 直接授予授权并入队。
  - 已有 `failed/cancelled/interrupted` → 复用该行重置为 `pending/waiting_for_consent`，保留累计 Usage。
  - 已有 `unknown_remote_result` 且未设置 `allow_unknown_remote_retry` → 整次请求拒绝，返回 `VISUAL_UNKNOWN_REMOTE_RESULT_REQUIRES_CONFIRMATION`；显式允许后重置并重新执行。
  - `reanalyze=true` 且已有 `completed` → 新 `run_index`，成功后替换同页同 kind 的派生 chunk/source，旧行 `superseded`。
- `operation_id`（可选，1..128 ASCII `[A-Za-z0-9_.-]`）用于调用方幂等关联；`task_id` 由 `operation_id`+space+asset+hash 或请求配置确定，重复提交同一任务返回同一 `vst_` 身份。
- 原件字节变更/外部文件变更：规划与执行都校验 `content_hash`/大小，已变化或已遗忘则拒绝（`VISUAL_ASSET_STALE` / `VISUAL_ASSET_UNAVAILABLE`），不会把旧结果绑定到新原件。

## 3. 任务规划与 PDF 路由

- 目标：图片资产单页身份 `image`；PDF 使用 `lopdf` 提取的页序 `page:N`（1-based）与 `pdf_page_outline` 逐页文本层检测。
- 选择方式：`pages`、`page_range`、`all_pages` 互斥；PDF 必须明确选择。普通选择默认预算 **20 页/请求**；`all_pages=true` 是显式全文授权，仍受 **200 页硬上限**限制；超出返回 `VISUAL_BUDGET_EXCEEDED`，不会静默扩大范围。
- **OCR 路由**：有可靠文本层的页跳过视觉模型（返回 `skipped_text_pages`，继续使用 R4 本地文本提取）；仅无文本层页进入视觉 OCR。全选中页都有文本层时直接返回 `skipped_text_layer`，零 Provider 调用。
- **理解路由**：允许对文本层页按需进行视觉理解补充（显式选择），不替换原始提取文本。
- 损坏 PDF/页面 outline 失败/加密 PDF：规划/渲染明确失败，不伪造内容。
- 原生 PDF 输入：本轮未实现（统一走页面渲染）；不存在“模型读取整份 PDF 并猜测页码”的路径。

## 4. 授权（Consent）

- 创建任务时 `consent=false`：只写 `waiting_for_consent` 行并返回 `UiMindSpaceVisualConsent`：task_id、asset 文件名/ID、kind、Provider、Model、页码数组、页数/图片数、预计上传字节（标记估算）、预计 tokens、预计费用（按配置价格估算，或明确“未配置价格”）、动作说明（渲染/压缩、受限抽取、不授予工具、图片内容不可信）。
- 用户通过 `ConsentMindSpaceVisualAnalysis` 或 `visual-consent` 明确确认后才写入 `consent_scope/consented_at` 并入队。授权绑定 task + asset + 当前 `expected_content_hash`；hash 不符拒绝。
- 服务端每次执行前仍重新检查有效 vision 能力；不因授权改变 Provider 选择或扩大范围。
- 外部引用资产：`visual_asset_bytes` 要求既有 `extraction_authorized` 授权，并逐次重验原件 hash/可用性，不绕过 R4 外部引用门禁。
- 凭据敏感门禁：规划阶段对既有 asset chunks 复用 `leveler_mindspace::secret::ensure_no_secret`；命中凭据样式内容返回 `VISUAL_SENSITIVE_CONTENT_BLOCKED`。视觉派生 chunk 进入 Organizer 时继续通过同一检查。

## 5. 预算

| 预算 | 值 | 执行点 |
| --- | --- | --- |
| PDF 默认页数/请求 | 20 | 规划（`pages`/`page_range`） |
| PDF 硬页数上限 | 200 | 规划 / `all_pages` |
| 任务累计上传 PNG 字节 | 32 MiB | 执行前按同 task 其他页 `input_bytes` + 本页 PNG 字节检查 |
| 任务累计 Provider Token | 200,000 | 执行前按同 task 其他页 `usage.total_tokens` 检查 |
| 单页图片输入 | ≤20 MiB、≤40MP、最长边 ≤2048（媒体管线）；PDF 渲染 ≤1600px、≤12MP、≤20MiB | 预处理/渲染 |
| 单页输出 tokens | 4096（经 `clamp_auxiliary_request_budget` 再按 context 限制扣减） | 请求构建 |
| 单页 Provider 超时 | 180 秒 | 执行 |

超预算返回 `VISUAL_BUDGET_EXCEEDED`，要求拆分范围；不会悄悄继续无限调用。`allow_unknown_remote_retry` 仅允许重发结果未知页，不豁免页/字节/Token 预算。

## 6. 取消

- `CancelMindSpaceVisualAnalysis` / `visual-cancel`：
  - `pending`/`waiting_for_consent`：原子标记 `cancelled`（未发出请求，不计费、无未知结果）。
  - `running`：写 `cancel_requested=1`，进程内 worker 的 CancellationToken 被触发；已发送且无法确认结果 → `unknown_remote_result`（不声称取消费用为 0）；未发送 → `cancelled`；若 Provider 已返回明确成功则保留合法结果。
  - 已完成页面保留其合法结果与派生 chunk；不删除原件。
- 取消命令只作用于指定 asset/task 的未终态行，不触碰其他任务。

## 7. 崩溃恢复

- 启动恢复入口：`Application::recover_memory_captures` → MindSpace 启动恢复追加 `visual::recover_on_startup`；CLI `visual-analyze` 前调用 `recover_explicit`。
- Recovery 语义：
  - `running` 且 `request_dispatched=true` → `unknown_remote_result`（`remote_result_unknown=true`，错误码 `VISUAL_REMOTE_RESULT_UNKNOWN`），不自动重放。
  - `running` 且 `request_dispatched=false` → `interrupted`；有明确授权时 `resume_interrupted_visual_analyses` 将其置回 `pending` 并安排 worker；无授权保持显式状态。
  - `completed` 但 `index_state != indexed`（Source 写入后索引失败/崩溃）→ 重建/同步 `index.sqlite`；`rebuild_index` 不会复活被 Forget 的内容。
  - 之前已授权但未 claim 的 `pending` 任务在启动时被 worker 接管。
- 单元/集成覆盖：dispatched unknown 不重放、undispatched interrupted 可恢复、重复 claim 仅一 worker 成功、worker 写入前资产遗忘/变化拒绝、索引重同步。

## 8. 隐私与最小化

- 只发送选中页面/图片的渲染 PNG；不发送别的 Space 文件、不发送本地路径、不发送 API Key、不在日志/SQLite 保存 base64 原图或渲染图（仅在内存中短暂存在）。
- 图片压缩/透明合成/重编码不修改受管原件；原件预览继续使用原始字节。
- 视觉输出/分析行进入现有 Forget/Tombstone/Suppression：删除派生 chunks/sources、分析行、索引，记入文本抑制指纹，重建索引不复活；外部引用仍不删除外部原件。
- Prompt Injection：图片/PDF 文本均视为不可信数据；受限抽取任务不授予工具或副作用，模型无法产生宿主身份或控制流。

## 9. 成本与用量

- 每次 Provider 调用记录真实 `TokenUsage`（input/output/cached/cache-creation）与延迟到分析行 `usage_json`；失败后重试/多次调用累计。
- `estimated_cost_usd_micros` 仅按配置的 `ModelPricing` 与真实 Usage 计算；只要任一次调用缺少价格/缓存写费率不完整则为 `None`（未知），不把估算冒充账单。Pre-consent 预估明确标记“估算，实际以 Provider Usage 为准”。
- 账本：`model_requests` 新增 `mindspace_visual` 与 `mindspace_asset_proposal` 两条 lane；`sessions` 用量报告与 CLI 汇总按既有 `ModelCallKind` 显示。
- 视觉结果到知识提案、以及 Recall 读取均沿用既有链路，不触发额外 Provider 视觉调用；Recall 仅读既有 chunk。
