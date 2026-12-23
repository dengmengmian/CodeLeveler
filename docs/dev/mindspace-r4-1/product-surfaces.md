# Desktop / CLI / TUI 产品界面（R4.1.8 / R4.1.9）

## 1. 统一宿主能力与协议

三端共享同一组宿主命令、同一模型服务与同一状态表，不存在桌面专用 OCR 服务或独立数据库：

| 层 | 变化 |
| --- | --- |
| `leveler-client-protocol` | 协议 minor 1.26 → 1.27 additive；新增 `RequestMindSpaceVisualAnalysis`、`ConsentMindSpaceVisualAnalysis`、`CancelMindSpaceVisualAnalysis`；新增事件 `MindSpaceVisualAnalysisUpdated`；DTO `UiMindSpaceVisualAnalysis`、`UiMindSpaceVisualResult`、`UiMindSpaceVisualElement`、`UiMindSpaceVisualUsage`、`UiMindSpaceVisionModel`、`UiMindSpaceVisualConsent`、`UiMindSpacePageRange`；`UiMindSpaceAssetDetail` 增加 `visual_analyses`、`vision_models`、`default_vision_model`、`vision_unavailable_reason`；`UiMindSpaceActionResult` 增加 `error_code`、`visual_task_id`、`visual_analysis_ids`、`vision_model`、`consent_required`、`visual_consent`、`skipped_text_pages` |
| `leveler-app` | `mindspace/visual.rs` 规划/授权/执行/恢复/取消；`interactive.rs` 命令处理；公开 API `leveler_app::mindspace_visual` 供 CLI 与测试复用 |
| `leveler-cli` | `cli.rs` / `mindspace_cmd.rs` 子命令；`desktop_bridge.rs` 白名单与形状校验同步 |
| `desktop` | `security.cjs` 允许命令与严格校验；`knowledge.mjs` 资料视觉 UI；`styles.css` 布局样式 |
| `leveler-tui` | `mindspace.rs` 事件处理与资料详情视觉信息渲染 |
| schemas | `schemas/client_command.schema.json`、`runtime_event.schema.json`、`ui_session_snapshot.schema.json` 由 `UPDATE_SCHEMAS=1 cargo test -p leveler-client-protocol --features schema --test schema_export` 重新生成 |

命令参数（Rust 类型/JSON camelCase 由既有协议约定序列化）：

- `RequestMindSpaceVisualAnalysis`：`space_id`、`asset_id`、`expected_content_hash`、`kind`（`ocr`/`understand`）、`model`（可选 `provider/model`）、`pages` / `page_range` / `all_pages`（互斥）、`question`（≤500 字符）、`consent`（bool；false 时返回授权摘要）、`reanalyze`、`allow_unknown_remote_retry`、`operation_id`。
- `ConsentMindSpaceVisualAnalysis`：`space_id`、`asset_id`、`task_id`（`vst_`）、`expected_content_hash`、`consent=true` 的确认语义。
- `CancelMindSpaceVisualAnalysis`：`space_id`、`asset_id`、`task_id`（或取消指定资产任务）。
- Desktop bridge 形状校验：`msVisualTaskId = ^vst_[0-9a-z]{26}$`、页码/范围/kind/长度/互斥字段/可选模型与问题长度；非法字符串/越界直接拒绝，不能经 IPC 走私任意命令。

## 2. Desktop「知识空间 → 资料」

入口：既有 资料 tab → 选中图片或 PDF 资产。

| 需求 | 实现 |
| --- | --- |
| 图片查看 | 既有原件预览保留；详情采用左右分栏（`.knowledge-visual-split`：左侧原件预览，右侧视觉结果/控制） |
| 提取图片文字 | 按钮发起 `kind=ocr`；等待授权时先弹确认摘要（Provider/Model/文件/页数/图片数/估算上传字节/估算 token/费用估算/动作说明），用户确认后调用 consent |
| 图片理解 | 问题输入 + 发起 `kind=understand`，同样先授权确认 |
| PDF 逐页结果 | 视觉结果按页展示（缩略/页码卡片、状态、模型、用量、文字/描述/元素/解读/不确定/无法辨认/回答、来源） |
| PDF 选择范围 | 支持页码选择与范围输入；文本层页由服务端跳过并展示 `skipped_text_pages` 提示（“已优先使用本地文本提取，未调用视觉模型”） |
| 重新分析 | 每行/结果提供重分析入口（`reanalyze=true`），产生新 run 并替换当前页结果，旧历史保留 |
| 状态展示 | `未分析`、`等待授权`、`等待中`、`分析中`、`部分完成`、`完成`、`失败`、`已取消`、`结果未知/需要确认`、`已跳过（文本层）`、`模型不支持视觉`（无可用模型时显示原因） |
| 模型信息 | 显示可用 vision 模型列表与默认模型；无模型/默认不支持视觉时显示 `vision_unavailable_reason`，不伪装可运行 |
| 进度与结果 | 列出每页/每任务状态、Provider/Model、页数/图片数、真实 token/缓存/请求数/耗时/可选估算费用 |
| 证据与来源 | 模型派生标识（`model_derived`、`validation_status`）、来源页、analysis/source/chunk 标识、Provider/Model/Prompt/Schema 版本；结果旁提示“模型派生，非人工核验” |
| 可点击定位 | 结果卡片提供“定位来源片段”按钮跳转到来源与定位区，并可回到对应页的派生片段/原始提取片段；来源与定位区保留 `evidence_level`、locator 与 `source_id`；不绘制虚假坐标框（`text_regions` 以文本段落/区域描述展示，不生成 bounding box） |
| 人工确认/修正 | 已完成/历史结果提供“以笔记确认/修正”，复用既有“新建 Markdown 笔记”对话框（预填来源、model_derived/Provider/Model/analysis 标注与结果文本），用户可编辑/修正后经既有 `create_mind_space_note` 保存，后续沿用既有 Node/Revision/Proposal 流程；不会改写视觉分析行、原件或原始提取文本，视觉结果仍保持 model-derived 标记，不新增第二套审批 |
| 不伪造 | 模型 OCR 与原件预览分区显示，来源徽标与“非人工核验”文案始终可见；失败/部分/未知状态不显示为成功；不把模型推断写成原文 |
| 实时更新 | 订阅 `mind_space_visual_analysis_updated` 事件并在当前打开资产时局部刷新，`repaint(true)` |
| Renderer 边界 | `knowledge.mjs` 只经 `window.desktopHost.command` 发送类型化命令；不调用 Provider HTTP API、不打开 SQLite、不读取 Key；敏感操作仍在宿主鉴权 |

样式新增：`.knowledge-visual-split` 分栏、`.knowledge-visual-controls`、`.knowledge-visual-row`、`.knowledge-visual-field`、状态色、`.confirm-body{white-space:pre-line}`（授权摘要换行展示）。

## 3. CLI（`leveler mindspace assets ...`）

新增子命令（`products/codeleveler/leveler-cli/src/cli.rs`）：

```text
leveler mindspace assets visual-models [--json]
leveler mindspace assets visual-analyze <asset_id> --kind ocr|understand
    [--model provider/model] [--pages 1,3-5 | --range 1-5 | --all-pages]
    [--question TEXT] [--consent] [--reanalyze]
    [--allow-unknown-remote-retry] [--operation-id ID] [--json]
leveler mindspace assets visual-consent <asset_id> --task vst_... --hash <blake3>
leveler mindspace assets visual-cancel <asset_id> [--task vst_...]
leveler mindspace assets visual-show <asset_id> [--json]
```

行为：

- `visual-analyze` 不带 `--consent` 时只创建等待授权任务并打印授权摘要（Provider/Model/文件/页数/图片数/估算上传字节/估算 token/估算费用/动作），不发送图片；带 `--consent` 直接确认发送（适用于显式授权的脚本/用户）。
- 默认阻塞等待任务终态并打印结果、状态、用量/估算费用、错误码与跳过文本层页；`--json` 输出 `{result, analyses}` 结构化内容。
- `visual-show` 显示每页/分析的状态、Provider/Model、结果（文本/描述/元素/解读/未知/回答）、用量、来源和错误；`assets show` 包含 `visual_analyses`。
- `visual-cancel` 对运行中/等待任务发送取消；`visual-models` 列出有效 vision 路由与不可用原因。
- CLI 通过 `leveler_app::mindspace_visual` 显式作用域调用同一宿主规划/授权/取消/恢复逻辑，不另写 Provider 请求。

测试：`products/codeleveler/leveler-cli/tests/mindspace_visual_commands.rs` 使用本地 TCP mock OpenAI 兼容服务验证等待授权 → 确认 → 完成 → 用量/审计 → 取消；以及模型不支持视觉报错与文本层 PDF 跳过视觉。

## 4. TUI `/memory` 资料视图

- `leveler-tui/src/mindspace.rs` 订阅 `MindSpaceVisualAnalysisUpdated`，更新/插入对应分析条目并刷新当前资产详情（同时保持既有资产条目/模型列表）。
- 资料详情新增视觉区块：可用视觉模型/默认模型/不可用原因；逐页/逐分析状态与类型；Provider/Model；`model_derived` 标记；页码、run/attempt；真实用量、请求数、缓存、可选估算费用；错误码/错误信息；结果字段（可见文字、视觉描述、元素、解读、未知、无法辨认、回答）；来源与派生 chunk 标识；跳过文本层的提示。
- 不把模型输出显示为原件文本：区块分栏/标签明确“模型派生（未人工核验）”，原件预览与提取视图仍独立。
- 实时状态：TUI PTY 验收中，任务运行期间打开详情能看到 `分析中`/模型信息，完成后重新打开/接收更新显示 `完成`、结果、用量与 `model_derived` 来源页。详情显示时仍可用键盘/Esc 返回，既有导航回归测试通过。
