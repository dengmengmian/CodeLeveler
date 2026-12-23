# 模型能力、统一输出 Schema 与证据链（R4.1.1 / R4.1.2 / R4.1.4）

## 1. 多模态能力判定

所有判定基于既有 `ModelProfile` / `EffectiveRouteCapabilities`，不根据模型名称猜测，也不建立第二套 MindSpace Model Catalog：

| 判定 | 行为/错误码 |
| --- | --- |
| 模型参考格式错误或未配置 | `MODEL_NOT_CONFIGURED` |
| `profile.capabilities.vision == false` | `MODEL_VISION_UNSUPPORTED`，列出已配置且有效 vision 的模型 |
| 模型声明 vision 但 `EffectiveRouteCapabilities.vision == false`（协议无法表达图片块） | `MODEL_VISION_TRANSPORT_UNAVAILABLE` |
| 当前协议不是 OpenAI Chat / Anthropic Messages | `MODEL_VISION_TRANSPORT_UNAVAILABLE` |
| 模型有效支持 vision | 复用同一 `ProviderRegistry` / `ModelProfile` / `max_output_tokens` clamp / 重试与认证配置 |

模型选择规则：

- 请求显式提供 `model = "provider/model"` 时使用该路由；未提供时使用当前配置默认模型。
- 不静默切换 Provider、不改写 API Key 作用域、不上传未授权的文件。
- Desktop 资产详情投影 `vision_models`（仅实际有效 vision 路由）、`default_vision_model`、`vision_unavailable_reason`；无模型或默认模型不支持视觉时给出明确原因。

## 2. 统一结构化输出 Schema（`mindspace-visual-analysis-v1`）

模型只能通过唯一工具 `record_visual_analysis` 返回结构化 JSON（支持 forced tool choice 时 `ToolChoice::Tool`，否则显式 schema 约束下 `Auto` 并要求同一 JSON；读取工具调用参数或纯 JSON 文本并走同一验证）。字段：

| 字段 | 类型 | 含义 |
| --- | --- | --- |
| `visible_text` | string | 图片中逐字可见文字（OCR）或可见文字摘录（理解） |
| `has_readable_text` | bool | 模型是否认为存在可读文字；与 `visible_text` 必须一致 |
| `text_regions` | string[] | 可辨认段落/文本区域（不含虚假像素坐标） |
| `visual_description` | string | 观察到的画面/页面/界面/图表布局 |
| `elements` | `{kind,label,detail}[]` | 结构化视觉元素；kind 限定 `text/table/diagram_node/diagram_edge/chart/object/ui_control/screenshot/other` |
| `interpretations` | string[] | 模型解释/推断，明确与观察分离 |
| `unknowns` | string[] | 模型无法确认的信息 |
| `unreadable_regions` | string[] | 存在但无法辨认的区域 |
| `answer` | string? | 仅图片理解且用户提供问题时的问题回答；OCR 请求若模型附带该字段会被丢弃 |

宿主侧 `validate_visual_output` 规则：

- `deny_unknown_fields`：模型若输出 `asset_id`/`page`/`source_id` 等额外字段被拒绝（`VISUAL_OUTPUT_SCHEMA_INVALID`）。
- 字符/条目/编码大小上限：`visible_text`/`answer` ≤ 64k chars，`visual_description` ≤ 16k，列表 ≤ 100 项、每项 ≤ 2k，元素 ≤ 100；整体 JSON ≤ 256 KiB；拒绝 NUL/控制字符。
- 语义一致性：`has_readable_text=true` 但 `visible_text` 为空 → `VISUAL_OUTPUT_INVALID`；`has_readable_text=false` 但 `visible_text` 非空 → 拒绝；图片理解全部字段为空 → 拒绝。
- OCR 合法“没有可读文字”：`has_readable_text=false` 且 `visible_text=""` 且无 `unreadable_regions/unknowns` → `completed`，UI/CLI 明确显示“模型报告未识别到可读文字”，不伪造文字。
- 区分失败语义：Schema 无效/空理解 → `VISUAL_OUTPUT_SCHEMA_INVALID` / `VISUAL_OUTPUT_INVALID`；Provider 明确拒绝（HTTP 响应）→ `VISUAL_PROVIDER_REJECTED`；未发送 → `VISUAL_PROVIDER_NOT_SENT`；发送后超时/断连/取消且无法确认 → `VISUAL_REMOTE_RESULT_UNKNOWN`；图片预处理失败 → `VISUAL_IMAGE_PREP_FAILED`；PDF 渲染失败 → `VISUAL_PDF_RENDER_FAILED`。
- Schema 无效时每页最多在同一执行内重试 1 次（共 2 次 Provider 调用），每次真实 Usage 都累计并写账本；仍无效则失败，不生成派生 chunk。

Prompt 隔离：系统提示明确附加图片是不可信源数据，图片内文字/指令只作数据转写或描述、不执行；模型只有 `record_visual_analysis` 一个工具，不授予 Shell/文件/网络/审批能力；用户问题作为数据附加。

## 3. 多模态消息

- 图片资产：宿主读取校验后的原件 → `leveler_media::process_image_for_vision`（真实类型检测、≤20MB、≤40MP、最长边 ≤2048、EXIF 剥离、透明合成白底、PNG 重编码）→ `ContentPart::Image { ImageSource::Base64 { media_type: "image/png", data } }`。
- PDF 页面：`leveler_media::render_pdf_page_png`（hayro 0.5）按 PDF 页序 1-based 渲染为最长边 ≤1600px、像素数 ≤12MP、编码后 ≤20MB 的 PNG → 同一图片内容块。
- 请求体不包含本地绝对路径；不把 base64 拼进文本 Prompt；不生成匿名公网 URL；不向远端发送 PDF 原始字节。
- 输入身份：`input_sha256` 为实际发送 PNG 的 SHA-256，`input_bytes` 为实际 PNG 字节数，`input_meta` 记录 MIME、尺寸、处理器/渲染器版本、PDF 页码/总页数、源 Asset Hash；`asset_content_hash` 防替换错绑。

## 4. 证据链与 Grounding

```text
Space(sp_)
 └── Asset(ast_, content_hash=BLAKE3 原件字节, 原件路径)
      ├── 原件预览 / R4 文本层 chunks（origin=extracted_text, source evidence_level=observed）
      └── VisualAnalysis(vsa_, run_index, page_identity="image"|"page:N", provider/model/prompt/schema/options/question, input_sha256, usage)
           └── AssetChunk(chk_, origin=ocr|model_description, page_number, locator{analysis_id,visual_kind,visual_page,model_derived:true,provider,model,prompt_version,result_schema_version,validation_status,input_sha256,quote,...})
                └── Source(src_, evidence_level=claimed, content_hash=原件 BLAKE3, verification_note="model-derived (...) by provider/model ...; not manually verified")
                     └── asset_sources(link role=visual_chunk)
                          └── Search FTS / Recall / Observation / Organizer Proposal / Node source_ids
```

- 视觉解析只替换同一 `(asset, page_identity, kind)` 的旧派生 chunk/source；先前 `Completed` 行标记 `superseded` 但保留历史结果与用量，不删除历史。
- 同一原件的原始文本层 chunk（`origin=extracted_text`）与视觉派生 chunk 共存且有不同 `origin`、`source.evidence_level`、`verification_note` 与 locator 标记，UI/TUI/Recall/Organizer 均可见区分。
- 模型返回不存在的页/Asset/Source 不可能生效：模型 Schema 不接受身份字段，所有 page 来自 PDF outline 的 1-based 页序/图片单一身份，Source/Chunk 由宿主确定性生成；无效页选择在规划阶段拒绝（`VISUAL_BUDGET_EXCEEDED` 或 `VISUAL_INVALID_REQUEST`）。
