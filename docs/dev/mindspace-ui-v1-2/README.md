# MindSpace UI V1.2 · 正式实现、验证与收口文档

本目录记录 CodeLeveler Desktop MindSpace UI V1.2 的正式产品实现（R1–R6）、真实 Electron 验收、Obsidian GUI 验证、安全集成、最终 main 复验与清理。所有实现均落在正式产品，不以 v0.3 原型、演示存储或模拟 PDF 冒充生产能力。

## 当前状态

| 项目 | 值 |
| --- | --- |
| 起点 main | `4d6ae85c4fb0c2d54b8612fc584aa63f2bcbb2dc`（UI V1.1 Final；tree `5ba6a0f86608d8c776bbc0a092bfd56400f232fc`） |
| 设计祖先 | `26c9e166`、`a23ad06e`（v0.3 审计/原型与设计收口；设计 worktree 与分支保留） |
| 实施提交 | `d7209d53`、`7b827342`、`a049d37b`（均为本地提交，无 AI/Codex trailer） |
| Source Commit / Tree | `a049d37b7d8efba2edd431c30ce320ea925b4997` / `4cb41b8ad0713757377a0be49d595e6050ad9b44` |
| 本地 main | fast-forward 至 `a049d37b`，未 force/reset；更后的 docs/evidence-only commit 不改变源码树 |
| 构建 | `1.0.30 (a049d37b7d8e)`；干净 main 构建二进制 SHA-256 `74c80db78b36639b32d758c12b0aa4f684b6eb16718603e9b3102ff1a6ab64ce` |
| 真实 Electron 验收 | 分支与最终 main 各 PASS：63 checks / 0 failure / 0 renderer error / 11 screenshots |
| 精确 10k 图谱 | PASS：13 checks；10,000 节点数据、Runtime 查询有界 240 节点 / 239 边、UI 240 节点 / 238 边 |
| Obsidian | 文件级 `obsidian_compat` PASS；隔离 Obsidian.app 1.9.12 真实 GUI PASS（4 张截图 + summary） |
| 最终工程门禁 | workspace check、rustfmt、clippy `-D warnings`、arch、Desktop build/lint/typecheck/unit、仅改动相关 Rust 回归全部 PASS |
| 安装版本 | **未替换** `/opt/homebrew/bin/leveler`；`INSTALLED_VERSION_UPDATED = NO` |
| 发布 | 未 Push / Tag / Release；Windows/Linux 与正式安装未测，`RELEASE_READINESS = NOT_GO` |

> `USER_VISUAL_SIGNOFF = PENDING`：真实 Electron 截图已产出并记录差异，但最终视觉签署属于用户动作，本轮不代替用户宣称通过。

## 结论摘要

- **R1 Frontmatter / Markdown**：通过 `yaml` 仅做校验与值投影，保留原始字节；修复 serde_yaml 零缩进 `mkp_relations` 序列，阅读/编辑不再泄漏 YAML 或重复 H1。Markdown 使用 `marked` lexer + 手写 DOM allowlist，支持 CommonMark/GFM、安全链接、代码高亮/复制、表格横向滚动、图片/缺失占位/Lightbox、Wikilink/相对链接、TOC、查找、滚动恢复。
- **R2 编辑 / 保存**：默认直接编辑；单一 CM6 EditorView 共享同一 Markdown 文档；内联标题同步首个 H1 与 `mkp_title`；Properties 可折叠，自定义单行可编辑、托管只读；900ms 防抖单飞自动保存复用既有 CAS/Revision；冲突对比与草稿保护；排除 YAML 与 H1 的选区保护；IME、Undo/Redo、列表续行、`⌘S`、选区格式浮条。
- **R3 文件操作**：Runtime typed protocol + Desktop IPC 校验 + Rust Authority；右键菜单、键盘上下文菜单、新建笔记目标目录树（含内联创建子文件夹）、新建文件夹、重命名/移动笔记与文件夹（迁移链接）、复制路径、安全移到回收站与恢复。Renderer 不直接写 Vault。
- **R4 力导向图谱**：真实 Node/Relation/Wikilink/Source 数据；确定性力导向、悬停邻居/提示/淡化、缩放 0.25–4、平移、拖节点、选中/双击打开、搜索、全局/局部、筛选/颜色组/标签模式/力学/减少动效、键盘与持久设置；10k 有界投影与降级。
- **R5 真实验收**：隔离 HOME/Vault/State/Electron Profile/workspace + 真实 debug Runtime + 共享 Bridge；READER（PDF/OCR/图片/TXT/DOCX）、Review、Backup/Cutover 与独立窗口回归；真实 Obsidian GUI 双向编辑。
- **R6 集成与清理**：本地 main fast-forward、干净源码重建并复验、临时 HOME/Profile/10k fixture/Cargo 隔离环境已清理；实施 worktree 与临时分支删除；设计 worktree/分支、证据、旧 Memory 与用户真实 Vault 保留。

## 报告索引

| 文档 | 内容 |
| --- | --- |
| [report.md](report.md) | 总报告：实施范围、关键设计、问题修复、验收汇总与剩余项 |
| [implementation-ledger.md](implementation-ledger.md) | 提交、工作区、改动范围、失败样本与修复历史 |
| [markdown-renderer.md](markdown-renderer.md) | R1 Markdown 渲染、安全边界、图片/链接/阅读交互 |
| [frontmatter-correctness.md](frontmatter-correctness.md) | serde_yaml 根因、无损字节验证、非法 YAML fail-closed |
| [live-preview-editor.md](live-preview-editor.md) | R2 Live Preview、源码模式、选区保护、IME/键盘/格式 |
| [autosave-and-cas.md](autosave-and-cas.md) | 防抖单飞、CAS、冲突对比、草稿恢复、关闭对话框 |
| [file-tree-operations.md](file-tree-operations.md) | R3 typed protocol、IPC、Rust Authority、目录选择与错误 |
| [file-identity-and-links.md](file-identity-and-links.md) | Node/Source/Revision/Relation 身份保持与链接迁移 |
| [delete-and-recovery.md](delete-and-recovery.md) | 回收站、恢复、与 Forget 的区别及冲突处理 |
| [force-directed-graph.md](force-directed-graph.md) | R4 力导向图谱、交互、设置、无障碍与数据正确性 |
| [graph-performance.md](graph-performance.md) | 精确 10k 数据集测量、边界、降级与 DOM 预算 |
| [real-electron-acceptance.md](real-electron-acceptance.md) | 真实 Electron 隔离验收环境、63 检查与证据 |
| [obsidian-compatibility.md](obsidian-compatibility.md) | Obsidian 文件级兼容 + 隔离真实 GUI 验证 |
| [visual-comparison.md](visual-comparison.md) | v0.3 原型 / V1.1 当前 Electron / V1.2 实现视觉对照与差异 |
| [ux-acceptance.md](ux-acceptance.md) | 重复操作与文案收敛；响应式、键盘、空/错/冲突状态 |
| [security-and-permissions.md](security-and-permissions.md) | 信任边界、IPC allowlist、授权、路径/符号链接、XSS/链接安全 |
| [regression.md](regression.md) | Desktop / MindSpace / Memory / Agent / Schema / Architecture 回归 |
| [final-main-validation.md](final-main-validation.md) | 安全集成、最终 main 干净构建与复验、清理结果 |
| [acceptance-matrix.md](acceptance-matrix.md) | Final Gate 逐项结果、证据映射与限定说明 |
| [evidence/](evidence/) | 验收 JSON、截图、日志、字节检查、10k 记录、Obsidian 证据 |

## 证据位置

- `evidence/real-electron/`：实施分支干净源码的 63 检查 acceptance.json 与 11 张 v12 截图。
- `evidence/main-validation/real-electron/`：合入 main 后同脚本重跑的 63 检查与截图、日志。
- `evidence/main-validation/graph10k/`：最终 main 的 10k 编译/Electron 验收 JSON、截图与 scale-10000.json。
- `evidence/graph10k/`：实施分支同口径 10k 证据。
- `evidence/frontmatter/byte-checks.json`：真实生产模块生成的 serde/CRLF/无效 YAML 字节 Hash 与行级变更。
- `evidence/obsidian-gui/`：隔离 Obsidian GUI 截图与 summary。
- `evidence/main-validation/logs/`：workspace check、clippy、arch、rustfmt、Desktop 测试/构建/lint/typecheck、Rust 回归日志。
- `evidence/logs/`：实施分支 Desktop 门禁日志。

## 明确边界与未测项

- 本轮在 macOS (Darwin 25.6.0, aarch64) 验证；Windows/Linux 未运行真实产品验收。
- 未执行历史已忽略的 24h Soak、3 天 Dogfood、完整 100/10 Token 矩阵（沿用 R5 Final 的 DEFERRED/NOT_RUN）。
- 未 Push、Tag、Release，未替换已安装版本。
- 真实外部 Provider 只由隔离 fixture SSE Provider 替代；PDF OCR 仍通过真实 Runtime 同意与 model_derived 路径。
- 数学公式、Mermaid、脚注、HTML 渲染、插件体系不在本轮范围。
- 文件操作目前仅覆盖笔记与文件夹；受管 Asset 的移动/重命名未实现（操作会 fail-closed 保护受管资源目录）。
- 跨 Space 目标目录选择未实现；新建笔记目标目录树限定当前 Space。
- 桌面中文 IME 由 Chromium composition 事件验证，未对第三方输入法逐版本人工测试。
- `USER_VISUAL_SIGNOFF` 待用户最终查看截图确认。
