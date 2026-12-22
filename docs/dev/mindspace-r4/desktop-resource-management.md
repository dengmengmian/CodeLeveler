# Desktop 资料管理（R4）

## 1. UI 范围（复用 R3 知识空间）

- 在现有「知识空间」一级页面新增 tab `资料`（`resources`），复用现有知识空间布局/样式/事件流，不创建独立应用。
- 工具栏：搜索框（文件名/内容，300ms debounce）、`导入资料`、`登记外部引用`、`刷新`。
- 列表：原始文件名、类型、大小、解析状态 badge、索引状态、原件可用性；解析失败显示真实错误；空/加载/错误/搜索无结果状态；搜索命中显示位置标签（第 N 页/段落/表格行/行号/文件名匹配）+ snippet。
- 详情：
  - 元数据：原始文件名/显示名/解析器版本/片段数/相关节点数/导入更新时间/哈希/asset_id/存储类型；PDF 页数、图片尺寸（并明确未做 OCR/视觉理解）、DOCX 段落/表格统计、文本编码。
  - 原件预览 vs 提取内容视图明确区分：PDF 返回原件 bytes（有界 8 MiB）用 `<embed>` 原件预览，同时显示带页码的提取内容；图片 `<img>` 显示原件并注明未做理解；TXT 解码原件文本预览 + 提取视图；DOCX 仅显示“提取内容视图（DOCX）”，明确不还原 Word 分页排版；外部未授权引用显示授权提示。
  - 片段：页码/段落/表格标签、origin、chunk_id、source_id、文本；搜索/证据跳转时高亮对应 chunk。
  - 生成资料知识提案：可选 focus 输入 + 按钮；发送 `propose_mindspace_asset`，展示接受/完成/失败 banner；模型不直接改 Vault。
  - 相关节点：可跳转到笔记 tab 打开；来源列表展示 source_id/kind/locator。
  - 操作：重试解析、外部引用授权提取、遗忘（确认对话框，warning/danger）。
- 知识节点详情与提案/待处理证据中的 Source 行：若 `source.locator.asset_id` 存在，显示 `打开原件` 按钮，跳转资料 tab 并定位 `page/paragraph/chunk_id`。
- 页面重载/会话切换/连接重连由现有 knowledge 模块处理；资源查询同样 `query_id` 关联与超时未知态，不自动重放动作。

## 2. 安全边界

- 文件选择：Desktop 主进程 `desktop:mindspace-asset` 通过受控 `dialog.showOpenDialog` 选择本地文件，返回路径；renderer 仅通过 `import_mind_space_asset` typed command 发送。模型没有可触发原生选择器或该命令的工具。
- IPC 校验：
  - `desktop/src/security.cjs` allowed-set 增加 8 个 R4 命令；exact keys、session_id 一致、ID/hash/path/filter/limit/offset 边界；`import_mind_space_asset.path` 必须 absolute、≤4096 bytes、无控制字符/NUL；`reference_only`/`remove_original` 必须 boolean。
  - `leveler-cli/src/desktop_bridge.rs` 二次校验相同命令 shape/长度/分页/路径绝对性。
  - Runtime 再做 Space 绑定/权限、授权路径、symlink/大小/哈希/解析/提交权威校验。
- 测试：`security.test.mjs`（32 项全 PASS，含新增合法/非法 R4 命令）；Desktop Node 421/421；真实 Electron fixture 与真实 Provider 验收。
- 客户端不直接访问 SQLite/Vault；所有投影来自宿主；原件 base64 预览仅在原件 hash 验证通过后返回。

## 3. 真实验收

1. 确定性 Electron fixture（`scripts/r4-resource-fixture.mjs`，证据 `evidence/desktop-r4-fixture/`）：
   - 真实导入真实 cupsfilter PDF、PNG、DOCX；验证原件存储于 `04-Resources/Assets/`、解析/页码/表格提取、PNG `<img>` naturalWidth/Height、DOCX 提取视图标记；
   - 搜索 `ALPHA_R4_PDF` 命中 page 1 并高亮 chunk；动态 fixture Organizer 创建提案；审批中心展示证据/Diff/`打开原件`；从提案跳转原件高亮第 1 页；批准/提交后 Vault 生成含真实页面结论的 Markdown（`03-Knowledge/资料部署结论.md`）；
   - 详情显示相关节点；导入 TXT 后遗忘，确认托管原件删除；renderer reload 后资料列表/详情恢复；`page_errors = []`，`passed = true`。
2. 真实 Provider Desktop（`scripts/r4-mindspace-real.mjs`，证据 `evidence/desktop-real/`）：
   - 真实 DeepSeek Provider 经 `api_key_env = DEEPSEEK_API_KEY`；真实 PDF 导入 → 真实 Organizer 生成 1 个提案 → 证据/Diff/来源按钮 → 批准/提交（Vault 文件 `04-Resources/部署与回滚手册摘录.md` 含 ALPHA_R4_PDF）→ 证据跳转高亮第 1 页 → 搜索第 1 页 → 新 Session 真实回答“第 1 页”并带 asset/source/chunk 引用 → reload 持久化；legacy memory 文件 0；`passed = true`。
3. 真实 TUI PTY（`tui_r4_acceptance.py`，证据 `evidence/tui-pty-r4.log`）：11/11 检查 PASS（资料计数、列表含 parsed/text_unavailable、详情页定位与 source 行、搜索命中 p.1、Esc 恢复）。
4. 真实隔离 Obsidian（`obsidian-r4-validation.mjs`，证据 `evidence/obsidian-r4/`）：Obsidian 看到 `04-Resources/Assets/...` 真实附件、附件 wikilink 解析到原件、Obsidian 移动笔记保持 Node ID、移动 PDF 后 reconcile 按内容 hash 重定位并保持 Asset/Source ID 且搜索仍定位 page 1、`.obsidian` 配置不被 MindSpace reconcile 修改。
