# MindSpace UI V1 · 开发与验收文档

本目录记录 CodeLeveler Desktop「MindSpace UI V1 · Independent Knowledge Workspace」的实现、契约映射、真实 Electron 验收、视觉对照、回归结果与遗留风险。正式设计参考保存在 [`docs/design/mindspace-ui-v1/`](../../design/mindspace-ui-v1/README.md)。

## 当前状态

| 项目 | 值 |
| --- | --- |
| Branch / Worktree | `mindspace-ui-v1` / `CodeLeveler-mindspace-ui-v1` |
| 基线 Commit / Tree | 分支起点 `7cd626aa2a4b21f7320bb6a25021e25186536c06` / `71c5373db94864c5da74fb042e760070e85a0f75`；实现提交 `49ebea43` + `ead6fd5e`；R5 Final main 同步 `cbb1bbd7` |
| 实现状态 | IMPLEMENTATION COMPLETE / VALIDATION COMPLETE（分支内）/ COMMITTED（本地分支）；NOT INTEGRATED |
| 真实 Electron 验收 | PASS：104 checks / 0 failed / 0 renderer errors，19 张截图；另 UX closure 41 checks / 17 张截图 |
| Rust / 架构门禁 | 见 [regression.md](regression.md)：Desktop 436 tests、MindSpace 137/1 ignored、Protocol 177、Memory 250、Agent 788、`./dev arch` PASS |
| 最终集成 | LOCAL_MAIN_INTEGRATION = BLOCKED（main 工作区存在并行未提交修改）；FINAL_MAIN_VALIDATION 未在 main 运行；分支候选已提交但未 Push/Tag/Release |

> 所有证据来自真实 Electron、真实 debug Runtime 与共享 Bridge；仅模型 Provider 使用本地隔离的测试 SSE fixture（不访问外部网络，不修改现有 HOME）。

## 架构摘要（独立原生窗口修订）

- 点击聊天窗口左侧「知识空间」或菜单 `MindSpace → 打开 MindSpace 知识空间` 打开**独立原生 BrowserWindow**（`src/mindspace.html` + `src/mindspace-window.mjs`）；再次打开聚焦已有窗口。
- 聊天窗口内容、会话、草稿和运行中任务不被替换或修改；关闭聊天不影响 MindSpace；关闭 MindSpace 不影响聊天。
- 主进程增加 Window Manager：窗口生命周期、`mindspace-session.json` 最近会话、`mindspace-window.json` 尺寸位置、退出前顺序检查聊天运行状态与 MindSpace 未保存草稿。
- MindSpace 使用最小权限 `preload-mindspace.cjs`：仅暴露会话/连接/重连、受控文件选择、外部链接、打开主窗口、交付已校验命令信封和退出检查；所有 `deliver` 命令经过 `validateMindspaceEnvelope`，并绑定 `mindspaceSessionId`。
- 两个窗口共用主进程唯一 `Bridge` 与 Runtime Host/Knowledge Authority；不启动第二套 Runtime/Capture/Dream/Scheduler。知识写回、权限、Revision、CAS、审批提交仍由 Runtime 负责。
- 两个窗口的 UI 状态分离：MindSpace 的工作区 Tabs/历史/面板/草稿按 session 存于 `localStorage` 前缀 `codeleveler.mindspace.workspace.v1.`；主题沿用共享设置键并跨窗口同步。

## 阅读顺序

| 文档 | 内容 |
| --- | --- |
| [report.md](report.md) | 总报告、关键决策、缺陷/修复、已知限制 |
| [prototype-mapping.md](prototype-mapping.md) | v0.2 原型到真实实现的映射与偏差 |
| [design-token-mapping.md](design-token-mapping.md) | Graphite Design Token 与几何/响应式映射 |
| [information-architecture.md](information-architecture.md) | 导航状态模型与持久化 |
| [workspace-shell.md](workspace-shell.md) | 独立窗口、图标栏、文件树、Space、多标签、Inspector |
| [editor-adapter.md](editor-adapter.md) | 自有 Editor Adapter 契约与 CodeMirror 6 边界 |
| [markdown-editor.md](markdown-editor.md) | 阅读/编辑、CAS 保存、Revision、冲突、草稿 |
| [reader-and-source-navigation.md](reader-and-source-navigation.md) | PDF/图片/DOCX/TXT、OCR/视觉对照、来源双向跳转 |
| [knowledge-graph.md](knowledge-graph.md) | 全局/局部图谱、关系正确性、筛选与性能 |
| [review-and-inspector.md](review-and-inspector.md) | AI 审核中心、非阻塞关联面板、上下文标签 |
| [r51-feature-preservation.md](r51-feature-preservation.md) | R5.1 Usage/Backup/Restore/Cutover/Health 保留路径 |
| [runtime-protocol-integration.md](runtime-protocol-integration.md) | Window Manager、IPC 边界、命令/事件、断线重连 |
| [real-electron-acceptance.md](real-electron-acceptance.md) | 真实 Electron 环境、104 检查、窗口 12 项验证、特殊状态覆盖 |
| [visual-comparison.md](visual-comparison.md) | v0.2 参考对照、1600/1280/960 × 浅/深主题与偏差说明 |
| [ux-audit.md](ux-audit.md) | UX-R1 修改前真实界面审计（A01–A20） |
| [action-inventory.md](action-inventory.md) | 逐区入口责任与删除/移动/保留清单 |
| [redundant-controls.md](redundant-controls.md) | 重复按钮与冗余控件处理证据 |
| [copy-simplification.md](copy-simplification.md) | 文案精简与必须保留的安全/状态信号 |
| [interaction-hierarchy.md](interaction-hierarchy.md) | 工具栏/菜单/面板信息层级 |
| [responsive-refinement.md](responsive-refinement.md) | 1600×1000 / 1280×800 / 960×600 响应式细化 |
| [visual-before-after.md](visual-before-after.md) | Before/After 同尺寸主题数据对照与 UX 度量 |
| [edge-state-validation.md](edge-state-validation.md) | 未初始化/Legacy/Disabled/无权限/空 Vault/权限撤销/断线重连/OCR/大图 |
| [review-flow-validation.md](review-flow-validation.md) | Approve/Commit/Reject/Defer/Resume/Reassess/Conflict/Unknown 闭环 |
| [legacy-e2e-migration.md](legacy-e2e-migration.md) | 旧 R3/R4/R5.1 脚本审计与场景迁移映射 |
| [final-closeout-report.md](final-closeout-report.md) | 最终总报告与 17 问回答、未测项 |
| [final-closeout-matrix.md](final-closeout-matrix.md) | Section 13 Final Gate 最终矩阵与集成状态 |
| [regression.md](regression.md) | Desktop 与 Rust/架构门禁最终结果 |
| [acceptance-matrix.md](acceptance-matrix.md) | 功能覆盖矩阵（与 final-closeout-matrix 一致） |
| [evidence/](evidence/) | Before/After/最终边缘 JSON/截图、命令日志、manifest |

## 设计参考来源与完整性

- 本地收到的是**目录展开副本** `/Users/mengmian/Desktop/mindspace-ui-v1-reference-v0.2`，不是原始 ZIP；任务书给出的 ZIP SHA-256 `b0e76f8147370fbd68b1ef373bc0bab0acc03c2314d7f7e85243af0c194ff490` 无法由目录独立复算，记录为来源断言而非实测文件 Hash。
- 参考目录中**缺少 `pdf-reader.png`**，与任务书列出的七个条目不一致。已核实目录仅有 README、HTML 与四张截图；未伪造该截图，`docs/design/mindspace-ui-v1/screenshots/` 仅保存实际收到的四张截图及逐文件 SHA-256（见 `SHA256SUMS`）。
- 已复制的文件与源目录逐字节一致（见下表）；`prototype.html` 来自 `mindspace-ui-v1-prototype-v0.2.html`，其余文件名保持一致。

| 文件 | SHA-256 |
| --- | --- |
| `README.md` | `1e315e94d8231e4135e8484e4963fa5755ca3ba0017965b5006d9124d0dd989a` |
| `prototype.html` | `28f01af2d05e80415b74687c075285bded19fc4c785abcd703bfd4e227870335` |
| `screenshots/graph-rail-active.png` | `fb8f335eb85033d5a2ad98d7d60b1eaf6c43bcaba99b7b58ff02ef5fb19503a5` |
| `screenshots/workspace-compact.png` | `603df37ae8aeef04607e5124598cb24fc94c5b3fb6e1ecaeb7322774e13fcf92` |
| `screenshots/workspace-dark.png` | `fcfb45659ad27fb6723513eb4db26f523c93e76a5b600031bc5b1ae7a2839b9d` |
| `screenshots/workspace-light.png` | `534c317a3d0b35e8c72a80c53eb74b3a111d64aec2a1f1663e8f350fb8e0fce2` |
