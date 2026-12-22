# 图片处理（R4）

## 1. 已实现能力

- 格式识别：真实 magic bytes 判定 PNG / JPEG / WebP（`%PDF` 等其他格式不会被误判为图片）。
- 原件管理：与文档相同的哈希校验导入、受管原件存储、同内容去重、导入恢复、移动重定位、Forget。
- 元数据：仅解析文件头获取真实 `width × height` 与 `format`；不完整/非法头部明确 `Failed`，不伪造尺寸。
- 解析状态：`metadata_only`（无文本 chunk；`understanding=not_performed`，`ocr=not_performed`）。
- 预览：Desktop 资料详情在验证原件 hash 后，以有界 base64 原始 bytes 显示 `<img>`（真实 PNG 64×48 在真实 Electron 中 `naturalWidth=64, naturalHeight=48`）；不显示时明确为不可用/未授权。
- 关联：每个图片资产有 asset metadata Source（`kind=image`，locator 带 asset_id/filename/size/hash/解析状态），可被 Node/Proposal 通过 source_id 引用；搜索可按文件名找到图片并展示可用性。

## 2. 验证

| 验证 | 结果 | 证据 |
| --- | --- | --- |
| PNG 真实 64×48 导入、尺寸、原件字节一致、预览 base64 | PASS | `r4_assets::image_formats_are_identified_with_dimensions_and_no_fake_understanding` |
| JPEG 头 + 尺寸 | PASS | 同上（合成 SOF 头） |
| WebP VP8X 头 + 尺寸 | PASS | 同上（合成头，非解码渲染） |
| 真实 fixture PNG/JPEG 导入 + `assets verify` | PASS | `evidence/performance-r4.json`、CLI tests、Obsidian R4 `diagram.png` 在 Obsidian vault 可见 |
| 真实 Desktop `<img>` 原件预览 | PASS | `evidence/desktop-r4-fixture/r4-fixture-evidence.json`（image_preview 64×48 complete） |
| 未执行 OCR/视觉理解 | 明确标注 | 元数据与 UI 文案 “未执行 OCR 或视觉模型理解”；图片不生成文本 chunk |

## 3. 图片内容理解：NOT_TESTED（未实现）

- **IMAGE_UNDERSTANDING = NOT_TESTED**：未实现图片语义理解/视觉模型描述；当前真实 Provider 配置 `capabilities.vision = false`，Desktop 对纯图片附件也不宣称图像理解。图片导入与预览 PASS 不等于图像理解 PASS。
- **OCR_SUPPORT = NOT_TESTED**：未集成 OCR 引擎；扫描 PDF/图片不自动转文本。扫描 PDF 明确 `text_unavailable`，不会用文件名或 AI 猜测冒充原文。
- 图片与 Node/Source 关联通过 metadata Source 与正常证据链路成立；不会因为图片无法 OCR 而阻断原件保存与导出。
- WebP：核心解析器覆盖真实 WebP 头与尺寸；本机 macOS `sips` 不支持写 WebP，因此未生成真实 WebP 图像做 Desktop/Chromium 渲染验收；真实 GUI 图片预览验收使用真实 PNG/JPEG。
