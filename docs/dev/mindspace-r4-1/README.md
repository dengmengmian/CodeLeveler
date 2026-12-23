# MindSpace R4.1 · Model-Native Vision & OCR

本目录是 R4.1 的正式交付文档、fixture、验收脚本与脱敏证据。R4.1 直接复用现有 Model Catalog / Provider Runtime 多模态能力，不引入传统 OCR 引擎、第二套 Provider 注册中心或第二知识库，实现图片 OCR/理解、扫描 PDF 页面渲染视觉识别、文本层优先路由、明确授权、预算/取消/恢复、模型派生证据链，以及 Desktop / CLI / TUI、Search / Recall / Organizer / Forget 接入。

## 正式文档

| 文档 | 内容 |
| --- | --- |
| [provider-vision-capability.md](provider-vision-capability.md) | 模型/协议视觉能力判定、不静默切换、Fail Closed 负控 |
| [multimodal-transport.md](multimodal-transport.md) | PNG 图片块、既有 Provider Runtime 传输、无本地路径/base64 持久化 |
| [model-native-ocr.md](model-native-ocr.md) | 统一结构化 Schema、OCR/理解、Prompt Injection、10 类真实样本质量 |
| [pdf-page-vision.md](pdf-page-vision.md) | hayro 页面渲染、资源边界/失败测试、文本层路由、混合/扫描 PDF |
| [source-and-evidence-grounding.md](source-and-evidence-grounding.md) | 宿主身份、page/chunk/source lineage、model_derived |
| [vision-job-lifecycle.md](vision-job-lifecycle.md) | 状态机、幂等、取消、恢复、真实 Runtime SIGKILL 验收 |
| [consent-privacy-and-cost.md](consent-privacy-and-cost.md) | 授权摘要、最小发送、敏感门禁、预算、真实用量/估算成本 |
| [desktop-vision-ui.md](desktop-vision-ui.md) | Desktop 资料视觉 UI、笔记确认/修正、Revision/CAS、IPC 安全 |
| [search-recall-forget.md](search-recall-forget.md) | 单一索引、Recall 标记、Organizer/Proposal、Forget |
| [real-provider-evaluation.md](real-provider-evaluation.md) | 真实 DeepSeek 视觉评测、原始输出/评分/失败历史 |
| [real-desktop-acceptance.md](real-desktop-acceptance.md) | 真实 Electron + 真实 Provider + TUI PTY 验收 |
| [legacy-regression.md](legacy-regression.md) | Legacy Memory / R3 / Coding Agent / 最终回归 |
| [performance-and-usage.md](performance-and-usage.md) | 资源边界、用量与成本观测 |
| [r5-readiness-update.md](r5-readiness-update.md) | R5 就绪与 NOT_TESTED 清单 |
| [acceptance-matrix.md](acceptance-matrix.md) | 需求 → 实现 → 证据矩阵 |
| [implementation-ledger.md](implementation-ledger.md) | 文件级实现台账 |
| [report.md](report.md) | 最终交付报告、Gate 结果、Commit/Tree/清理状态 |

## 辅助工作笔记

`architecture.md`、`contract-and-provenance.md`、`lifecycle-and-cost.md`、`product-surfaces.md`、`search-recall-proposal-forget.md`、`real-provider-acceptance.md`、`r5-readiness.md` 保留为 R4.1 开发过程中的详细笔记，正式结论以上表为准。

## 核心原则

1. 复用既有模型目录、Provider Runtime、多模态消息与账本，不新增 Provider 注册/Key/路由或 OCR 服务。
2. 不引入 Tesseract/PaddleOCR/EasyOCR；PDF 页面只用纯 Rust `hayro` 渲染为 PNG 后交视觉模型。
3. 视觉结果是 `model_derived`/`claimed` 派生证据，不是人工核验原文，不改原件。
4. 导入 ≠ 授权；显式确认后才发送选中图片/页面，无永久静默同意。
5. 请求已发出但结果未知时进入 `unknown_remote_result`，不自动重放。
6. 单一 Search 索引与 Forget 真相源；重建索引不复活已遗忘内容。
