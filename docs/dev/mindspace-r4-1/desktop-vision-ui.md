# Desktop「知识空间 → 资料」视觉界面

## 功能

- **分栏展示**：`.knowledge-visual-split` 左侧原件预览（不改原件），右侧“模型原生视觉解析（OCR / 图片理解）”控制与结果。
- **模型与控制**：选择有效 vision 模型（无模型/默认不支持时显示原因与配置提示，不静默运行）；PDF 页范围输入（如 `2`、`2-5`、`2,4,6`）；理解问题输入（≤500 字符）；按钮“提取图片文字/提取扫描文字”“理解图片内容/分析页面内容”。
- **授权确认**：首次请求弹出 `.confirm-modal`，展示 Provider / Model、文件、页面/图片数、预计上传规模、估算 tokens/费用（标明估算）、动作与不可信数据提示；确认后才调用 `consent_mind_space_visual_analysis`；取消则保持等待授权。
- **逐页/逐任务状态**：未分析、等待授权、等待中、分析中、部分完成、完成、失败、已取消、未知远端结果、已跳过文本层、模型不可用原因；展示 `model_derived`、`validation_status`、Provider/Model、页/图片、run/attempt、prompt/schema 版本、用量（requests/tokens/缓存/耗时/可选估算费用）、输入字节与 SHA 前缀、错误码/错误。
- **结果分区**：可见文字、视觉描述（模型观察）、结构化元素、模型解读（需核验）、未确认信息、无法辨认区域、问题回答；注明模型派生、非人工核验，不伪装成原件正文；不伪造 bounding box（文本区域只按文本/标签/元素描述）。
- **操作**：取消任务、重试/重新分析（未知结果显式确认）、定位来源片段（回到来源/定位区，不绕过证据列表）；结果卡提供“以笔记确认/修正”。
- **实时事件**：`mind_space_visual_analysis_updated` 局部更新对应分析行，`repaint(true)`。

## “以笔记确认/修正”与 Commit Authority

- 点击已完成/历史结果的“以笔记确认/修正”，打开既有“新建 Markdown 笔记”对话框，预填：
  - 来源资料文件名、页码/图片；
  - `模型派生结果：provider/model · kind · validation_status · analysis_id`；
  - 不覆盖原件/原始提取文本的说明；
  - 可见文字/视觉描述/解读/未知/回答。
- 用户在既有对话框中编辑标题/正文后点击保存，走既有 `create_mind_space_note` → `commit_user_proposal` → **KnowledgeCommitAuthority**，生成 Node、Revision、审计事件；不创建第二套审批/权限，不修改视觉分析行/原件/原始文本层 chunk，结果仍为 `model_derived`。
- 真实 Electron E2E 已验证：
  1. 真实图片 OCR 完成后点击该按钮，预填内容含来源文件、`model_derived`、Provider/Model、`ALPHA_R4_PDF`；
  2. 用户修改标题与正文（加入“用户人工修正”和“2027 年生效”）并保存；保存后查看 Revision 详情，正文持久化；
  3. 原件 PNG 的 SHA-256 前后一致；legacy memory 文件数 0；
  4. 外部并发修改笔记文件后，在打开的旧编辑器中保存，出现“保存冲突：未覆盖任何一方内容”；磁盘保留外部编辑、未写入 `STALE_DRAFT_SHOULD_NOT_WRITE`（过期 hash 拒绝覆盖）；
  5. 返回资料详情，视觉分析行仍保留原模型输出 `model_derived`，与用户修正笔记区分；
  6. 页面重载后笔记内容、外部编辑保留与视觉结果仍在。
- **权限/隔离**：笔记与视觉操作都经当前 session/active Space 的既有 typed 命令与 Commit Authority；Render 进程无 SQLite/Provider API 访问，全部走 `window.desktop` 白名单 IPC；权限/路径/凭据门禁继续使用 R4 既有实现与测试。

## IPC 安全

- `security.cjs` 将 3 条视觉命令加入精确白名单/前缀条件，校验 `msVisualTaskId=^vst_[0-9a-z]{26}$`、页码/范围、kind、question 长度、互斥字段、显式 consent 等；Rust `desktop_bridge.rs` 再次校验。
- 单测：Desktop `npm test` 421/421、`security.test.mjs` 32/32、`npm run build`（policy + syntax）通过。

## 真实 Electron 验收

`evidence/desktop-real-run.log`、`evidence/desktop-real/r41-real-evidence.json`、截图（含 `r41-real-note-confirmed.png`、`r41-real-note-cas-conflict.png`）：
`passed=true`, `split_layout=true`, 3 次授权确认弹窗，图片 OCR、搜索命中、扫描 PDF OCR、文本 PDF 跳过视觉、图片理解、笔记确认/修正、Revision、CAS 过期 hash 拒绝、模型结果区分、legacy memory 0、重载持久化；`page_errors=[]`。
**NOT_TESTED**：Windows/Linux Desktop、打包版安装、像素级视觉 diff。
