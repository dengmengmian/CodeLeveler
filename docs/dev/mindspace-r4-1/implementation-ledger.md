# 实现台账（文件级）

基线：worktree `/Users/mengmian/Develop/app/CodeLeveler-mindspace-r4-1`，分支 `mindspace-r4-1-model-vision`，HEAD `2643890252cbdbce3edd51b0ff2ebbcd4c728a77`（R4 final main）。当前所有改动尚未 commit。

## 1. 新增文件

| 文件 | 职责 |
| --- | --- |
| `capabilities/leveler-media/src/pdf_render.rs` | 纯 Rust PDF 页渲染（hayro 0.5），有界 PNG、页码 1-based、加密/损坏/超限显式错误、catch_unwind；单测用真实 `manual-zh.pdf` |
| `capabilities/leveler-mindspace/src/visual.rs` | 视觉分析类型/状态/枚举、统一输出 Schema 校验与解析、确定性 ID/config key、结果文本与派生行构造、MindSpaceService 写入/替换/恢复/取消/重同步接口 |
| `capabilities/leveler-mindspace/tests/r41_visual.rs` | 5 项核心测试：校验、完成/lineage/search/forget/rebuild/重分析、恢复/取消、PDF 文本层 outline、行确定性边界 |
| `products/codeleveler/leveler-app/src/mindspace/visual.rs` | 视觉模型选择/能力判定、授权摘要、规划/去重/预算/PDF 路由、确认/取消、后台 worker、Provider 多模态执行与 bounded retry、用量/账本、写回、启动恢复、CLI 公开 API 的视图构造 |
| `products/codeleveler/leveler-app/tests/mindspace_visual.rs` | 6 项集成测试（授权/OCR/搜索/去重/重分析/取消/未知重试/理解；PDF 路由；校验/预算/敏感；Schema 重试/Provider 拒绝/恢复；外部引用授权；Organizer lineage） |
| `products/codeleveler/leveler-app/tests/mindspace_visual_real_provider.rs` | `#[ignore]` 真实 DeepSeek 视觉验收（图片 OCR、扫描 PDF OCR、理解+问题） |
| `products/codeleveler/leveler-cli/tests/mindspace_visual_commands.rs` | 2 项 CLI 契约测试（本地 TCP mock OpenAI 服务；授权/确认/查询/取消/不支持模型/文本层跳过） |
| `products/codeleveler/desktop/scripts/r41-mindspace-vision.mjs` | 真实 Electron + 真实 Provider + 隔离 HOME 的 R4.1 E2E 脚本，产出证据 JSON 与截图 |
| `docs/dev/mindspace-r4-1/tui_r41_acceptance.py` | 真实 PTY TUI 验收脚本（运行中/完成状态、结果/用量/来源页、真实图片内容块请求） |
| `docs/dev/mindspace-r4-1/fixtures/*` | 自建 PNG/扫描 PDF/文本 PDF fixture 与 SHA-256 manifest |
| `docs/dev/mindspace-r4-1/*.md`、`evidence/*` | 设计、契约、验收矩阵、报告与证据 |

## 2. 修改文件

| 文件 | 改动 |
| --- | --- |
| `capabilities/leveler-media/Cargo.toml` | 新增 `hayro = "=0.5.0"` |
| `capabilities/leveler-media/src/lib.rs` | 导出 `pdf_render`；新增 `process_image_for_vision`（透明合成白底）复用同一管线的 `process_image_impl`；新增测试 |
| `capabilities/leveler-mindspace/src/lib.rs` | 导出 `visual` 模块与类型/常量 |
| `capabilities/leveler-mindspace/src/ids.rs` | 注册 `vsa`、`vst` ID 前缀 |
| `capabilities/leveler-mindspace/src/state.rs` | `asset_visual_analyses` 表与索引、行读写/claim/取消/事务应用（验证资产 active/hash，替换旧派生 chunks/sources，写分析行）、`forget_asset_derived` 删除分析行 |
| `capabilities/leveler-mindspace/src/asset_import.rs` | `visual_asset_bytes`：校验 active/外部引用 extraction 授权/存储/字节哈希 |
| `capabilities/leveler-mindspace/src/parse.rs` | `PdfPageTextInfo`、`pdf_page_outline` 有界逐页文本层判定，加密/损坏显式错误 |
| `runtime/leveler-provider/src/registry.rs` | `profile_snapshot(&ModelRef)` 同步读取已解析模型能力 |
| `runtime/leveler-runtime-storage/src/model_request_repo.rs` | `ModelCallKind::{MindSpaceVisual, MindSpaceAssetProposal}` 及其字符串映射 |
| `products/codeleveler/leveler-cli/src/sessions_cmd.rs` | 新调用类别显示标签 |
| `products/codeleveler/leveler-client-protocol/src/mindspace.rs` | 协议常量与视觉 DTO/授权摘要/页范围；扩展资产详情与 action result |
| `products/codeleveler/leveler-client-protocol/src/command.rs` | 新增 3 条命令及 `session_id()` 分支 |
| `products/codeleveler/leveler-client-protocol/src/event.rs` | 新增 `MindSpaceVisualAnalysisUpdated` |
| `products/codeleveler/leveler-client-protocol/src/lib.rs` | 导出新增类型与常量 |
| `products/codeleveler/leveler-client-protocol/src/version.rs` | minor 1.26 → 1.27（additive） |
| `schemas/*.json` | 按既有 schema export 测试重新生成（命令/事件/快照） |
| `products/codeleveler/leveler-app/src/mindspace/mod.rs` | 注册 `visual`；worker 去重集合、每分析取消 token 映射及方法 |
| `products/codeleveler/leveler-app/src/interactive.rs` | 3 条命令校验与服务端处理、后台规划/确认/取消/worker 调度、action result/事件发射 |
| `products/codeleveler/leveler-app/src/mindspace/asset.rs` | 资产详情填入视觉分析与可用模型/默认模型/不可用原因；文献观察与提案保留 `chunk_origin`/`model_derived` |
| `products/codeleveler/leveler-app/src/mindspace/dream.rs` | 新增按 `ModelCallKind` 请求的计划入口；资产提案走 `MindSpaceAssetProposal`，普通 Dream 保持原类别 |
| `products/codeleveler/leveler-app/src/mindspace/organizer.rs` | 提示观察携带 `chunk_origin`/`model_derived` |
| `products/codeleveler/leveler-app/src/mindspace/recall.rs` | Recall 证据标注来源类型、Provider/Model、模型派生/非人工核验 |
| `products/codeleveler/leveler-app/src/mindspace/projection.rs` | 初始化资产详情新增视觉字段 |
| `products/codeleveler/leveler-app/src/memory/capture.rs` | 启动恢复追加视觉任务恢复 |
| `products/codeleveler/leveler-app/src/lib.rs` | 公开 `mindspace_visual` 包装 API（`models`/`plan_explicit`/`confirm_explicit`/`cancel_explicit`/`show_explicit`/`recover_explicit`/`run_explicit`） |
| `products/codeleveler/leveler-cli/src/cli.rs` | 新增 `visual-analyze` / `visual-consent` / `visual-cancel` / `visual-show` 子命令与参数 |
| `products/codeleveler/leveler-cli/src/mindspace_cmd.rs` | 子命令实现、授权/结果/用量输出、页范围解析、`assets show` 展示 |
| `products/codeleveler/leveler-cli/src/main.rs` | 传递 layout 给 mindspace 命令 |
| `products/codeleveler/leveler-cli/src/desktop_bridge.rs` | 3 条新命令的 IPC 白名单与形状校验 |
| `products/codeleveler/leveler-tui/src/mindspace.rs` | 视觉事件处理、状态合并、资料详情视觉区块与测试 |
| `products/codeleveler/leveler-tui/src/reducer/runtime_apply.rs` | 将 `MindSpaceVisualAnalysisUpdated` 路由至 mindspace 事件处理 |
| `products/codeleveler/desktop/src/security.cjs` | 命令白名单/前缀条件与 `vst_` 等严格形状校验 |
| `products/codeleveler/desktop/test/security.test.mjs` | 新增合法/非法视觉命令 IPC 校验用例 |
| `products/codeleveler/desktop/src/knowledge.mjs` | 视觉状态/选择/页范围/问题、授权弹窗、请求/确认/取消/重试、事件更新、分栏预览/结果/用量/来源/定位/以笔记确认修正 |
| `products/codeleveler/desktop/src/styles.css` | 视觉分栏、控件、结果卡与确认弹窗样式 |
| `Cargo.lock` | hayro 0.5 及其传递依赖锁定 |

## 3. 最终收口补充（2026-12-23）

新增：

- `products/codeleveler/leveler-cli/tests/mindspace_visual_runtime_kill.rs`：真实 `leveler serve` SIGKILL/重启/恢复/显式重试/在途 Forget 测试（`ManagedChild::kill()` SIGKILL，真实 socket IPC、真实 state/index、本地脚本化多模态 provider）。
- `products/codeleveler/leveler-app/tests/mindspace_visual.rs` 扩展：`vision_fail_closed_on_transport_format_rejection_and_missing_consent`（transport unavailable / missing model / no consent / provider 400 reject / incompatible response）；`harness` 增加 `mock/mr`（openai_responses + vision=true）。
- `capabilities/leveler-media/src/pdf_render.rs` 扩展测试：大页/宽页/2001 页/非法 edge/超 64MiB/多页 1-based/空输入/page 0/加密 PDF/并发确定性/无临时文件；修复 page 0 越界 bug。
- `docs/dev/mindspace-r4-1/fixtures/generate_visual_samples.swift`、`samples/*`、`labels.json`、`manifest.json`：10 类自建评测样本（zh/en 文本、表格、柱状图、流程图、UI、架构图、不确定模糊行、2 页扫描 PDF、图文混合 PDF）。
- `docs/dev/mindspace-r4-1/fixtures/evaluate_visual_samples.py`：真实 Provider 评测运行器（含 `LEVELER_R41_EVAL_RESCORE=1` 从 raw 重评模式）；`evidence/visual-eval/` 保存 raw/初始误报评分/修正评分。
- `docs/dev/mindspace-r4-1/` 正式收口文档：`provider-vision-capability.md`、`multimodal-transport.md`、`model-native-ocr.md`、`pdf-page-vision.md`、`source-and-evidence-grounding.md`、`vision-job-lifecycle.md`、`consent-privacy-and-cost.md`、`desktop-vision-ui.md`、`search-recall-forget.md`、`real-provider-evaluation.md`、`legacy-regression.md`、`performance-and-usage.md`、`r5-readiness-update.md`，并更新 `real-desktop-acceptance.md`、`acceptance-matrix.md`、`report.md`、`README.md`。

修改：

- `products/codeleveler/desktop/src/knowledge.mjs`：`visualConfirmationDraft` 使用 `asset.original_filename` 生成来源/标题；修复预填来源显示 Asset ID 的缺陷。
- `products/codeleveler/leveler-app/src/interactive.rs`：修复 R4 既有 clippy redundant_closure（`is_none_or(mindspace_id_ok)`），基线证据见 `evidence/clippy-baseline-r4.log`。
- `products/codeleveler/desktop/scripts/r41-mindspace-vision.mjs`：扩展真实 Electron E2E：以笔记确认/修正、Revision/历史版本、原件哈希不变、legacy memory 0、并发外部修改触发 CAS 冲突拒绝过期草稿、模型原输出与用户修正区分、重载持久化。
- `docs/dev/mindspace-r4-1/evidence/desktop-real/r41-real-evidence.json`：新增 note_* 断言字段（旧截图重复文件清理，保留正式截图）。
