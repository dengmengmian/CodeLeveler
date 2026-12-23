# 源码与 Provider 能力审计（R4.1.0）

## 1. 审计结论

| 问题 | 结论 |
| --- | --- |
| Model Catalog 如何声明图片输入能力 | `capabilities/leveler-model-catalog` 的模型 YAML 声明 `capabilities.vision`；`leveler-model` 的 `ModelCapabilities.vision` 与 `ProtocolCapabilities.vision` 经 `EffectiveRouteCapabilities::resolve` 取交集（模型声明 ∩ 协议能力）。 |
| Provider Runtime 支持哪些多模态输入格式 | `leveler-protocol` 的 OpenAI Chat（`content: [{type:"text"}, {type:"image_url", image_url:{url:"data:<mime>;base64,..."}}]`）与 Anthropic Messages（`{"type":"image","source":{"type":"base64","media_type":...,"data":...}}`）均支持 `ContentPart::Image { ImageSource::Base64 }` 用户消息内容块；工具结果内的图片块也已有独立处理。本轮只发送 PNG base64 数据 URI / base64 块。 |
| 二进制内容如何安全传输 | 不通过 URL 或本地路径让远端读取文件；宿主读取已验证原件、在内存中压缩/渲染为 PNG、base64 编码为 `ImageSource::Base64`，经 Provider Runtime HTTP 传输。日志、SQLite 分析行、chunk locator 只保存 SHA-256、字节数、尺寸与来源哈希，不保存 base64 或临时图。 |
| 已有图片处理/视觉调用可复用项 | `capabilities/leveler-media` 已有 `process_image`（真实类型检测、像素数/字节上限、downscale、EXIF 剥离、PNG 重编码）；`ViewImage` 工具经同一管线。本轮新增 `process_image_for_vision`（在同一管线基础上把透明像素合成到白底，避免透明扫描页被模型读成全黑）与纯 Rust PDF 页面渲染 `render_pdf_page_png`。 |
| Provider Usage/Token 如何持久化 | `ProviderRuntime::generate` 返回真实 `TokenUsage`（input/output/cached/cache creation/reasoning）；本轮在每条视觉分析行的 `usage_json` 持久化请求次数、真实 tokens、缓存 tokens、耗时、可选估算费用，同时通过既有 `record_auxiliary_call_in_registry` 写入 `model_requests` 账本，新增 `ModelCallKind::MindSpaceVisual`；资产 Organizer 提案使用新增 `ModelCallKind::MindSpaceAssetProposal` 独立归属。 |
| MindSpace R4 可复用字段 | 复用 `assets`（`ast_`、`content_hash`、`storage_kind`、`storage_path`、`parse_status`、`index_state`、`metadata_json`）、`asset_chunks`（含 `origin`、`page_number`、`locator_json`、`source_id`）、`sources`、`asset_sources`、`asset_imports` 的持久化/恢复思路、既有 `state.sqlite`/`index.sqlite`、既有 Proposal/Commit Authority/Revision/Recall/Forget。新增单一表 `asset_visual_analyses`，不新增数据库文件或第二知识真源。 |
| R4 图片/PDF 解析边界 | R4 PDF 仅 `lopdf` 文本层提取，扫描页 `text_unavailable`；图片仅头信息 `metadata_only`；均明确 `ocr=not_performed`、无视觉理解。R4.1 保留 R4 文本层解析与页码 grounding，新增视觉派生路径。 |
| Desktop 已有资料组件 | `desktop/src/knowledge.mjs` 已有资料 tab、列表/搜索/详情/原件预览/提取视图/来源/遗忘/提案；`security.cjs` 有严格 IPC 形状校验；`desktop_bridge.rs` 有命令白名单与校验。本轮在同一页面及同一宿主命令层扩展。 |
| 当前配置是否有可用 Vision 模型 | 本机 `~/.leveler/config.toml` 默认 `deepseek/deepseek-v4.1-flash-1214`；`deepseek-flash.yaml`（palias `deepseek-v4.1-flash-1214`）声明 `vision: true`，且真实 DeepSeek OpenAI-compatible 网关已实测图片 OCR/理解成功（见 `real-provider-acceptance.md`）。能力目录只作候选，真实调用作为验收。 |
| 真实能力区分 | 模型视觉声明、协议图片块支持、当前网关实际透传、用户授权分别判定。模型 `vision=false` 返回 `MODEL_VISION_UNSUPPORTED`；模型声明 vision 但当前协议/路线不能表达图片返回 `MODEL_VISION_TRANSPORT_UNAVAILABLE`；未配置模型返回 `MODEL_NOT_CONFIGURED`；真实网关失败如实失败，不回退文本接口伪造 OCR。 |

## 2. 设计分层与不变量

```text
capabilities/leveler-mindspace (数据/状态/派生证据，无网络)
  └── visual.rs              VisualAnalysis 模型、输出校验、宿主 Chunk/Source 构造、单表持久化与恢复服务
      state.rs               asset_visual_analyses 表 + 事务更新/替换派生 chunk/Forget 清理
      parse.rs               pdf_page_outline（文本层页面识别，供路由）
      asset_import.rs        visual_asset_bytes（外部引用授权、逐次 hash 校验）

capabilities/leveler-media (媒体能力，纯 Rust，无 unsafe)
  └── process_image_for_vision  图片解码/限制/EXIF 剥离/透明合成白底 PNG
  └── render_pdf_page_png       hayro 0.5（Apache-2.0 OR MIT）PDF 页渲染为有界 PNG

products/codeleveler/leveler-app (组合根 / 宿主编排)
  └── mindspace/visual.rs       Provider 选择与能力判定、授权摘要、任务规划/去重、后台 worker、
                                受控多模态请求、输出校验与写回、取消/恢复/预算、账本、事件
  └── interactive.rs            新增 3 条 typed command 处理
  └── mindspace/recall.rs       Recall 标注 model_derived 与 Provider/Model
  └── mindspace/asset.rs / organizer.rs  视觉 chunk 进入既有文献证据/提案链并携带 model_derived 标记

products/codeleveler/leveler-client-protocol
  └── command.rs / event.rs / mindspace.rs / version.rs   1.26 → 1.27 additive

products/codeleveler/leveler-cli
  └── cli.rs / mindspace_cmd.rs   visual-analyze / visual-consent / visual-cancel / visual-show
  └── desktop_bridge.rs           白名单与形状校验

products/codeleveler/leveler-tui
  └── mindspace.rs / reducer      资料详情展示视觉状态/结果/用量/页码/来源，实时更新事件

products/codeleveler/desktop
  └── knowledge.mjs / security.cjs / styles.css  资料详情视觉面板、授权确认、状态与来源、IPC 白名单
```

不变量：

1. 原件字节 BLAKE3 哈希是身份/完整性/去重/Forget 根；视觉任务与写回都以 `asset_content_hash` 绑定，原件变化或已遗忘时拒绝。
2. 模型永远不提供 `asset_id` / `source_id` / `chunk_id` / 页码；模型输出 JSON 使用 `deny_unknown_fields`，宿主绑定所有身份。
3. 视觉派生内容只写入既有 chunk/source 体系，`evidence_level=claimed`、`validation_status=model_derived`、locator 带 `model_derived:true`、`provider`、`model`、`prompt_version`、`result_schema_version`、`input_sha256`。
4. 同一 `(space, asset, asset_hash, page_identity, kind, provider, model, prompt_version, schema_version, options_hash, question)` 配置复用同一确定性 `vsa_` 分析身份；`reanalyze` 才产生新 `run_index` 并替换同页同 kind 的派生片段，旧行标记 `superseded`。
5. 不新增 Runtime/控制面/知识数据库/搜索真源；视觉工作队列是 `state.sqlite` 中一张持久化日志表，worker 由既有宿主 Runtime 进程驱动。

## 3. 依赖与许可证

- 新增唯一第三方依赖：`hayro = "=0.5.0"`（纯 Rust PDF 光栅化，`Apache-2.0 OR MIT`，`#![forbid(unsafe_code)]`，当前 1.90 工具链可编译；0.6+/0.10 需 Rust 1.92，因此固定 0.5.0）。传递依赖（`vello_cpu`、`skrifa`、`kurbo` 等）均为宽松开源许可证，无平台二进制或系统库要求，三端同一实现。
- 未引入 Tesseract/PaddleOCR/EasyOCR/OCR 微服务/PDF 原生上传接口。
- 新增的 `ModelCallKind` 只是既有账本枚举的 additive 变体，不改变已有 token 字符串与 schema。
