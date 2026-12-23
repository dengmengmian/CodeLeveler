# 多模态传输与图片输入

## 传输路径

```text
原件（受管/外部引用授权）
  ├─ 图片 → leveler-media::process_image_for_vision → PNG（最长边 ≤2048, ≤20MiB/40MP, 透明合成白底, EXIF 剥离）
  └─ PDF  → leveler-media::render_pdf_page_png → PNG（hayro, 最长边 ≤1600, ≤12MP, ≤20MiB）
        → base64 编码 → ContentPart::Image { source: Base64 { media_type: "image/png", data } }
        → 既有 ProviderRuntime::generate（非流式）通过 OpenAI Chat `image_url` data URI
          或 Anthropic Messages `{"type":"image","source":{"type":"base64",...}}` 发送
```

- 发送体只包含渲染/预处理后的 PNG 图片块、约束提示、可选用户问题与唯一工具 `record_visual_analysis` 的 JSON Schema。
- 不发送本地绝对路径、不发送原始 PDF、不生成匿名 URL、不写入 base64 到日志/数据库/chunk locator；分析行只记 `input_sha256`、`input_bytes`、尺寸、处理器/渲染器版本与源内容哈希。
- 图片预处理不改写原件；透明 PNG 必须合成白底，避免真实模型把透明区域当黑图。
- 输出通过 `ToolChoice::Tool`（支持 forced tool choice 时）或 `Auto` 读取同一工具参数/JSON 并进行严格 Schema 校验。

## 实测与测试

- 集成测试 `visual_requires_consent_then_sends_real_image_and_indexes_result` 断言实际 HTTP 请求包含 `data:image/png;base64,` 与 `record_visual_analysis`，不含测试根路径，也不在文本中传本地路径。
- 真实 DeepSeek 测试（`evidence/real-provider-r41.log`）与 10 组视觉样本真实评测（`evidence/visual-eval/`）通过真实网关接受 PNG 图片块并返回符合 Schema 的结构化内容。
- 协议层回归：`cargo test -p leveler-protocol -p leveler-model -p leveler-provider` 全 PASS（见候选验证日志）。
- **NOT_TESTED**：真实 Anthropic Messages 线路、流式视觉调用（本任务固定非流式）、多图同请求（当前按页/单图分析，一个任务顺序调度页面，避免一次请求携带多页造成预算/归属不清）。
