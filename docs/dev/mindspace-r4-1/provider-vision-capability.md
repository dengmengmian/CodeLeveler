# Provider / Model 视觉能力与 Fail Closed

## 结论

R4.1 直接复用 `leveler-model` 的 `ModelProfile` / `EffectiveRouteCapabilities` 与 `leveler-provider::ProviderRegistry`：

- 有效视觉能力 = 模型声明的 `capabilities.vision` **且** 当前协议能力 `ProtocolCapabilities::vision`；不是按模型名猜测，也不另建视觉 Provider 注册中心。
- `vision_models()` 只列出有效路线支持图片的模型；资产详情返回 `vision_models`、`default_vision_model` 与 `vision_unavailable_reason`。
- 请求模型解析（`products/codeleveler/leveler-app/src/mindspace/visual.rs::resolve_visual_model`）：
  - 无默认/未知模型引用 → `MODEL_NOT_CONFIGURED`；
  - 模型声明 `vision=false` → `MODEL_VISION_UNSUPPORTED`，并提示已配置的可用视觉模型；
  - 模型声明 `vision=true` 但有效协议不支持（如 `openai_responses` / `gemini_generate_content` 无图片适配）→ `MODEL_VISION_TRANSPORT_UNAVAILABLE`；
  - 任何失败都在**规划阶段**返回，不创建任务、不发送请求、不静默切换 Provider/模型。

## 负控证据

`products/codeleveler/leveler-app/tests/mindspace_visual.rs::vision_fail_closed_on_transport_format_rejection_and_missing_consent`（本次新增）：

| 场景 | 配置 | 观测 |
| --- | --- | --- |
| 文本模型不支持图片 | `mock/m`（`vision=false`） | `MODEL_VISION_UNSUPPORTED`；provider 请求 0 |
| Catalog/模型声明 vision，但当前协议 transport 不支持 | `mock/mr`（`vision=true`, `protocol=openai_responses`） | `MODEL_VISION_TRANSPORT_UNAVAILABLE`；请求 0；无分析行 |
| 未知模型 | `mock/not-configured` | `MODEL_NOT_CONFIGURED`；请求 0 |
| 无授权 | `consent=false` | `consent_required`、`waiting_for_consent`，请求 0，不产生搜索索引 |
| Provider 拒绝图片内容 | mock 返回 HTTP 400 `image input is not supported` | 终态 `failed` / `VISUAL_PROVIDER_REJECTED`，无结果、无派生片段，**不重试文本兜底** |
| 响应格式不兼容 | 200 但 `{}`（无 choices / 无受限工具调用） | 终态失败/未知（非 completed），无结果、无派生片段，无假成功 |

另外 `leveler-cli` 对不支持模型 / 错误页选择的命令测试（`visual_analyze_rejects_unsupported_model_and_bad_selection`）确认 CLI 同样 fail closed。

## 边界

- **NOT_TESTED**：真实 Anthropic 凭据下的真实视觉调用；真实 OpenAI Responses/Gemini 路由（当前无适配，已由确定性 transport 负控覆盖）；第三方网关对图片字段的额外拒绝模式。
- 模型声明 `vision=true` 并不保证网关实际支持；真实调用失败会被如实呈现为 Provider 拒绝/未知，不伪造 OCR，也不自动换模型。
