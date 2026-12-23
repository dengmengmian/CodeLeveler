# R4.1 需求 → 实现 → 验证矩阵

候选 Commit：`971b02c7e0e2a00956e2ca3a6e603f8ada3db65a`（Tree `700e3bc394f101103a6a4cddb29ed017ffde94fd`），基于 main `26438902`。
状态：PASS = 有当前候选上的日志/真实输出；PARTIAL = 有实现但真实覆盖有限；NOT_TESTED 单独列出。最终 main `73ab658a`（非临时路径干净副本）复验全部 PASS，见 `report.md` 与 `evidence/final-main-*`。

| 需求 | 实现 | 候选证据 | 状态 |
| --- | --- | --- | --- |
| R4.1.0 复用既有 Model Catalog / Provider Runtime / 多模态消息 / 账本 / 认证配置 | `mindspace/visual.rs`、`provider/registry.rs::profile_snapshot`、`ModelCallKind::{MindSpaceVisual,MindSpaceAssetProposal}`；无第二 Provider 注册中心/Key/路由/OCR 服务 | `candidate-validation-core.log`（provider/model/protocol/storage 全 PASS）、`candidate-clean-build.log` | PASS |
| R4.1.1 视觉能力判定、不静默切换、Fail Closed | `resolve_visual_model` / `vision_models`；`MODEL_VISION_UNSUPPORTED` / `MODEL_VISION_TRANSPORT_UNAVAILABLE` / `MODEL_NOT_CONFIGURED` | `mindspace_visual::vision_fail_closed_on_transport_format_rejection_and_missing_consent`（text 不支持 / openai_responses transport 不支持 / 未知模型 / 无授权 / Provider 400 拒绝图片 / 响应格式不兼容，全部 fail closed，无文本兜底） | PASS |
| R4.1.2 统一版本化输出 Schema、观察/解读/未知分离、拒绝模型伪造身份/未知页 | `leveler-mindspace/src/visual.rs` 校验；`deny_unknown_fields`、kind allowlist、长度/控制字符/一致性检查；宿主 IDs | `r41_visual::visual_output_validation_distinguishes_no_text_from_invalid_json`；`mindspace_visual::visual_schema_retry_provider_failure_and_recovery_are_explicit`（伪造 `asset_id` 拒绝）；`visual_request_validation_and_budgets_are_explicit` | PASS |
| 图片 OCR 与理解 | `kind=ocr/understand`；单工具 `record_visual_analysis`；问题仅理解 | 真实 Provider：`candidate-real-provider.log`（图片 OCR/扫描 PDF OCR/理解+问题）；复杂样本 `evidence/visual-eval/`（zh/en/table/chart/flowchart/ui/arch/uncertain 全内容检查通过）；TUI/CLI/Desktop | PASS |
| 表格/图表/流程图/架构图/UI 质量 | 同一 Schema + 提示区分观察/推断/未知 | 真实 DeepSeek 样本评分：table 20/20、chart 14/14、flowchart 16/16、ui 11/11、architecture 21/21、uncertain 9/9（raw 输出保存在 `evidence/visual-eval/raw/`；初始评分器大小写 bug 历史保留） | PASS |
| 扫描 PDF 路由：文本层本地提取、扫描页视觉 OCR、混合 PDF | `pdf_page_outline`；视觉规划跳过文本层并回传 `skipped_text_pages`；文本层页可显式理解 | `r41_visual::pdf_outline_identifies_text_pages_and_blank_scanned_pages`；`mindspace_visual::pdf_text_pages_skip_ocr_but_render_for_understanding`；真实样本 `scanned-2pages.pdf` 13/13、`mixed.pdf` 8/8（页 1 skipped，页 2 OCR）；Desktop 文本 PDF 跳过提示 | PASS |
| PDF 页面渲染、页码身份、有界资源/失败 | `leveler-media/src/pdf_render.rs`（hayro 0.5，≤64MiB、≤2000 页、≤1600px/≤12MP/≤20MiB PNG、加密/损坏/catch_unwind，修复 page 0 越界 bug） | `pdf_render` 5 测试全 PASS：真实中文 PDF、越界/损坏、100000×100000 大页/宽页/2001 页/64MiB+1/空输入/page 0、加密 PDF、4 线程并发确定性与无临时文件；`candidate-validation-core.log` | PASS（独立 CPU 超时未单测） |
| 多页选择、范围、显式全文、跳过已识别、单页重分析、预算 | 规划/`reanalyze`/预算（默认 20、硬 200、32MiB、200k token、4096 输出、180s） | `visual_request_validation_and_budgets_are_explicit`、`visual_requires_consent_then_sends_real_image_and_indexes_result`（去重/重分析/取消）、`candidate-validation-app-integration` | PASS（超大真实压力未测） |
| 证据链、model_derived、人工修正不覆盖原件 | `apply_visual_analysis_rows` 事务替换/旧 run superseded；Source `claimed`；locator `model_derived`；Recall/Organizer 标记 | `r41_visual::visual_completion_builds_model_derived_lineage_search_and_forget`；`mindspace_visual::visual_ocr_chunks_enter_organizer_proposals_with_model_derived_lineage`；真实 mixed 搜索页 1 `extracted_text`/页 2 `ocr`；真实 Desktop note E2E 原件 SHA 不变、模型结果保留 | PASS |
| 生命周期、幂等、取消、崩溃恢复、不重放 unknown | `asset_visual_analyses` 持久日志；确定性 ID；`cancel_visual_analyses`；`recover_visual_analyses` / `recover_on_startup` | `r41_visual::visual_recovery_never_replays_dispatched_unknown_remote_work`；`mindspace_visual` 恢复/取消测试；CLI 取消测试；**真实 Runtime SIGKILL 测试** `mindspace_visual_runtime_kill` PASS（页1保留、页2 unknown 不重放、显式重试后 chunks=2 无重复、在途 Forget 延迟响应不写回） | PASS |
| 授权、隐私、敏感门禁、预算、最小发送、不静默切换 | `consent:false` → waiting；`ConsentMindSpaceVisualAnalysis`；consent 摘要；`ensure_no_secret`；内存渲染 PNG 不落盘/base64 不持久化 | `visual_requires_authorized_external_asset_and_active_asset`、`visual_requires_consent_then_sends_real_image_and_indexes_result`；负控测试请求数 0 断言；Desktop 3 次授权确认弹窗 | PASS |
| 真实 Usage/估算成本与账本 | `VisualUsage` 累计真实 tokens/latency；价格估算或 null；`ModelCallKind` | 真实样本 11 次调用 23,325 tokens / 4,428 micro-USD；真实 provider 测试 3 次；`candidate-validation-core` 账本/存储测试 | PASS（未对账账单） |
| Prompt Injection 边界 | 图片内容视为不可信数据；单工具；Schema 拒绝身份字段；不扩大权限 | 实现 + 负控/虚构 ID 测试；**未做对抗性真实注入图像评测** | PARTIAL |
| Search / Recall / Organizer / Forget | 同一 FTS/索引；Recall 标记 model_derived；Organizer payload 带 chunk_origin/model_derived；Forget 删分析行/派生 chunks/source/抑制 | `candidate-validation-app-integration`（mindspace_integration 16、assets 4、visual 7 等）；真实 mixed 搜索；`mindspace_visual_runtime_kill` 在途 Forget；R4 既有 Forget/rebuild 测试全 PASS | PASS |
| Desktop 视觉 UI | 分栏原件/视觉、模型/页范围/问题、授权确认、状态/用量/来源/错误/未知、取消/重试/重分析/定位来源片段、以笔记确认/修正 | 真实 Electron E2E `candidate-desktop-real-run.log` + `r41-real-evidence.json`（全部 true、`page_errors=[]`）；Desktop build + 421 node tests + 32 security；R3 fixture E2E PASS | PASS（Windows/Linux/打包版 NOT_TESTED） |
| 笔记确认/修正真实 Electron E2E | 复用新建笔记对话框 + `create_mind_space_note` → KnowledgeCommitAuthority；Revision；CAS 冲突 | `r41-real-evidence.json`：`note_confirmation_e2e`, `note_source_lineage`, `note_revision_visible`, `note_original_asset_unchanged`, `note_legacy_memory_files=0`, `note_cas_stale_hash_rejected`, `note_model_result_distinct`, `note_reload_persistence` 全 true；截图 `r41-real-note-confirmed.png`/`r41-real-note-cas-conflict.png` | PASS |
| CLI / TUI 共享宿主能力 | CLI 4 子命令 + `assets show`；TUI `/memory` 视觉详情/事件 | `candidate-validation-cli-tui-agent-protocol.log`：CLI 6/2/4/2/1 全 PASS、TUI 1981 PASS；`candidate-tui-pty.log` passed=true/requests=2 | PASS |
| R4 Asset/Source/Search/Forget、R3/Legacy Memory、Coding Agent 回归 | 未改旧核心契约；新增 additive schema/协议 1.27 | `candidate-validation-core/app-integration`（memory 250+1、mindspace 全套、app lib 804、integration 全绿）；`leveler-agent` 783 PASS；R3 Desktop fixture `candidate-r3-desktop.log` passed=true；legacy memory 0 | PASS |
| Clippy / 架构 / 工作区编译 | 修复基线 R4 既有 warning；受影响 crates `-D warnings` | `clippy-baseline-r4.log`（R4 提交 26438902 上 interactive.rs:12304 redundant_closure 已复现）；`candidate-clippy.log` 8 crates 全 RC=0；`candidate-workspace-check.log` PASS；`candidate-arch.log` 50 packages/64 rules/0 ratchet | PASS |
| 真实强杀/恢复 | 真实 `leveler serve` SIGKILL + 重启 + 显式重试 + 在途 Forget | 测试代码与候选日志见 `mindspace_visual_runtime_kill`（原实现日志保存于候选验证输出；测试 PASS） | PASS |
| 真实文件/资源边界压力 | 大页/多页/越界范围/损坏/加密/透明/并发/无临时文件 | `pdf_render` 5 测试、alpha 测试、app 预算/取消测试；超时单独未触发 | PARTIAL（独立渲染超时未单测） |
| 不迁移旧记忆、不读用户私有数据、不替换 Homebrew、不 push/tag/release、不进入 R5、不改其他任务历史、不删 R0–R4 证据、保持 FullAccess Shell、不新增 Vault Shell/sandbox | 全部遵守；fixtures 自建；本地 main 合并经授权，未 push/tag/release；R0–R4 `docs/dev/mindspace-r4*` 未改 | git history/status + fixtures manifest + 最终报告 | PASS |

## NOT_TESTED（不阻止本轮核心工程收口，但不得扩大宣称）

- 真实 Anthropic Services/真实 Anthropic 凭据视觉线路；真实第三方网关非 OpenAI-compatible 路线。
- Windows/Linux Desktop 实机与正式打包安装；像素级 UI 视觉回归。
- Provider 最终账单逐笔对账。
- 真实进程 SIGKILL 发生在 Provider 响应已生成但网络未知等更细窗口（当前真实测试覆盖页1完成后页2在途、重启不重放与显式重试/Forget）。
- 对抗性真实 Prompt Injection 图片样本、单页 CPU 渲染独立超时、超大真实多页/32MiB 文件长时压力。
- 全 workspace 全量单测/Release/发布级 dogfood（项目规则限定）。
