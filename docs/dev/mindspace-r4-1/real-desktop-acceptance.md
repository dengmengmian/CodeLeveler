# 真实 Desktop 与 TUI 验收（R4.1.10）

## 1. 真实 Electron Desktop 端到端

脚本：`products/codeleveler/desktop/scripts/r41-mindspace-vision.mjs`。复用既有 Electron 启动与 native 文件对话框 seam，使用真实 Rust 宿主/daemon 与真实配置的 DeepSeek 视觉模型，在隔离 `HOME`（`os.homedir()/.leveler-r41-real-*`）下启动，真实导入 fixture PNG/扫描 PDF/文本 PDF，全程通过 Desktop UI 发起操作并检查页面状态与真实 Provider 结果。

运行（需已构建的 worktree 二进制与 desktop `node_modules`；脚本自行清理临时目录）：

```bash
node products/codeleveler/desktop/scripts/r41-mindspace-vision.mjs
```

证据：`evidence/desktop-real-run.log`、`evidence/desktop-real/r41-real-evidence.json` 以及真实界面截图：

- `r41-consent-1-image.png` / `r41-consent-2-scan.png` / `r41-consent-3-understand.png`（授权确认对话框，含 Provider/Model/文件/页面/图片数/估算上传量/Token/费用）；
- `r41-real-image-ocr.png`（图片 OCR 左右分栏、原件预览与结果并存）；
- `r41-real-scan-ocr.png`（扫描 PDF 逐页 OCR 结果，页 1 来源）；
- `r41-real-text-pdf-skip.png`（文本层 PDF OCR 被跳过并显示本地文本优先提示）；
- `r41-real-understand.png`（图片理解/问题回答与 model_derived 标注）。

实测输出（`r41-real-evidence.json`）：

```json
{
  "space_id": "sp_01maf94enqpqcbjreh6b61vjpq",
  "passed": true,
  "split_layout": true,
  "consent_dialog_shown": true,
  "consent_dialog_mentions_model": true,
  "image_ocr": true,
  "image_preview_and_result_visible": true,
  "image_ocr_search_hit": true,
  "scanned_pdf_ocr": true,
  "text_pdf_skip_banner": "提取图片文字：所选 2 页都有可靠文本层，已优先使用本地文本提取，未调用视觉模型。如需补充视觉理解请使用图片理解。",
  "text_layer_pdf_skips_vision_ocr": true,
  "image_understanding": true,
  "reload_persistence": true,
  "page_errors": []
}
```

脚本步骤：

1. 启动隔离配置的 Desktop 与真实 Runtime，打开知识空间 → 资料；
2. 导入 PNG，选择默认视觉模型，点击提取图片文字 → 断言授权确认弹窗（含 Provider/Model/文件/页面/预计上传量/费用估算）→ 确认 → 等待完成 → 断言原件预览与结果分栏、结果文本正确、`model_derived` 标注；
3. 在资料搜索中用 OCR 关键词搜索并命中该资料；
4. 导入扫描型 PDF，选择页 1 提取扫描文字 → 授权确认 → 完成后断言页 1 OCR 文本与来源页；
5. 导入文本层 PDF，选择 2 页执行“提取图片文字” → 断言不出现授权确认/不发送视觉请求，界面显示跳过提示与 `skipped_text_pages` 语义；
6. 对图片发起“理解图片内容”并填入用户问题 → 授权确认 → 完成后断言视觉描述/回答；
7. 重新加载窗口/会话，断言视觉结果与持久化仍在。

说明：真实运行证据证明的是 macOS 本机 Electron 与真实 Provider；未验收 Windows/Linux Desktop，也未对视觉界面的像素级视觉排版做自动 diff。

## 1b. 2026-12-23 收口扩展：笔记确认/修正真实 Electron E2E

扩展后的 `products/codeleveler/desktop/scripts/r41-mindspace-vision.mjs` 在真实图片 OCR 完成后新增并全部通过：

- 点击“以笔记确认/修正”，打开既有新建笔记对话框；断言预填内容包含来源文件 `页面文字样本.png`、`model_derived`、Provider/Model、`ALPHA_R4_PDF` 与原始模型文字；
- 修改标题和正文为人工确认修正版本，保存后经既有 `create_mind_space_note` / KnowledgeCommitAuthority 落入 Vault，Revision 历史版本可查看；
- 原件 PNG SHA-256 前后一致；legacy memory 文件数 0；
- 打开“编辑 Markdown”后模拟外部并发修改笔记文件再保存，真实 Electron 显示“保存冲突：未覆盖任何一方内容”，磁盘保留外部编辑且不含过期草稿（CAS）；
- 返回资料详情断言视觉分析行仍是原模型输出并保留 `model_derived`，与用户修正笔记分离；
- 页面重载后笔记内容（含外部编辑）与视觉结果仍在。

最新 `evidence/desktop-real/r41-real-evidence.json`：`passed=true`、`note_confirmation_e2e=true`、`note_source_lineage=true`、`note_revision_visible=true`、`note_original_asset_unchanged=true`、`note_legacy_memory_files=0`、`note_cas_stale_hash_rejected=true`、`note_model_result_distinct=true`、`note_reload_persistence=true`、`reload_persistence=true`、`page_errors=[]`。截图：`r41-real-note-confirmed.png`、`r41-real-note-cas-conflict.png`（以及原有 OCR/扫描/文本跳过/理解/授权截图）。

**未覆盖**：Windows/Linux/打包版真实 Electron、人工确认按钮的像素级视觉回归；R3/R4 既有真实路径在最终 main 上的回归另见 `legacy-regression.md`。

## 2. 真实 TUI PTY 验收

脚本：`docs/dev/mindspace-r4-1/tui_r41_acceptance.py`，使用真实 PTY、真实 worktree 二进制与本地启动的 OpenAI-compatible mock 多模态服务（10 秒延迟以观察运行状态），包含：

- 通过 CLI/Runtime 导入图片与扫描 PDF；
- 先用 CLI 完成扫描 PDF 视觉 OCR；
- 后台启动 CLI 图片 OCR，轮询 `visual-show` 直至状态为运行中；
- 在真实 PTY 中打开 `/memory` 知识空间 TUI 资料详情，观察“分析中”与模型信息；
- OCR 完成后重新打开详情，观察完成状态、真实结果文本、用量/估算费用、`model_derived` 标注与来源页码；
- 选择扫描 PDF 资料，验证页 1 来源与结果、提示与用量；
- 检查 mock Provider 实际收到 base64 图片内容块且共 2 次请求；
- Esc 关闭知识空间。

证据：`evidence/tui-pty-r41.log`：`"passed": true`、`"failed": []`、`"requests": 2`，逐项检查均 `ok: true`。

## 3. 未验证 / 明确限制

- 真实 Provider 验收只覆盖 DeepSeek OpenAI-compatible 路由（真实 Anthropic Messages 路由未用真实 key 实测；协议编码由既有单元测试覆盖）。
- 真实 Desktop 验收只在 macOS 以源码模式运行；未做打包版 Desktop 与 Windows/Linux 实机。
- 真实运行未测试未知远程结果下的真实 Provider 断连/超时（该路径由确定性集成测试覆盖取消/恢复语义）。
- 真实运行未核对 Provider 最终账单；界面/数据中的费用均为基于配置价格的估算。
