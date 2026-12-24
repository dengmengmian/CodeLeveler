# Real Electron Acceptance

## 环境与隔离

- **产品**：CodeLeveler Desktop Electron 44.5.1，真实 BrowserWindow + 独立 MindSpace window + preload `preload-mindspace.cjs` + shared Bridge + 真实 debug Runtime（`leveler` CLI `1.0.30 (a049d37b7d8e)`）。
- **隔离**：每次验收由脚本创建独立 `HOME`（`.leveler-ui-v12-*`）、`mindspace/vault`、`mindspace/state`、Electron Profile、临时 workspace；不访问用户真实 Vault，不停止其他任务 daemon。
- **模型 Provider**：仅模型侧使用本地是本地 loopback 的确定性测试 SSE Provider（视觉工具返回固定 `OCR_V12` 结果），不访问外网；文件、权限、审批、Revision、CAS、Knowledge Authority、Reconcile 全为真实产品路径。
- **脚本**：`products/codeleveler/desktop/scripts/mindspace-ui-v1-2.mjs`；`LEVELER_UI_V12_OUTPUT` 指定证据目录。
- **二进制身份（主最终验证）**：`1.0.30 (a049d37b7d8e)`，SHA-256 `74c80db78b36639b32d758c12b0aa4f684b6eb16718603e9b3102ff1a6ab64ce`（main 干净源码构建）。实施分支干净源码的二进制 SHA-256 为 `45b8c68c6826490878c43cba8cd1d1a542c30cc189f6fcf84f33ab47d3e13858`：版本/源码一致，绝对路径不同导致构建产物字节不同。

## 结果

| 验证 | 结果 | 证据 |
| --- | --- | --- |
| 分支干净源码真实 Electron | PASS：63/63 checks，0 errors，11 screenshots | `evidence/real-electron/` |
| 最终 main 干净源码真实 Electron | PASS：63/63 checks，0 errors，11 screenshots | `evidence/main-validation/real-electron/`、`logs/electron-acceptance.*` |
| 精确 10k 图谱（main） | PASS：13/13；240 节点投影；44ms max lag | `evidence/main-validation/graph10k/`、`logs/graph10k.out` |

## 63 项覆盖分组

1. **窗口与聊天**：独立 MindSpace 窗口（windows=2）、主聊天仍显示回复、无 renderer error。
2. **R1 Markdown/Frontmatter**：默认直接编辑隐藏 YAML/H1、Properties 托管只读/自定义可编辑、正文/属性/标题无损保存、serde 零缩进、Live Preview 标记、源码完整、CRLF 保护、复杂渲染/任务/代码高亮/表格/图片/外链安全/复制/Lightbox/TOC/查找/滚动恢复/相对链接保持阅读/缺失 Wikilink、非法 YAML fail-closed。
3. **R2 编辑与自动保存**：CAS 正文保存、标题双写、选中格式浮条、Undo/Redo、列表续行、IME composition、冲突两侧保留/草稿复制/重载确认/取消/采纳、脏关闭对话框。
4. **R3 文件操作**：右键菜单、非法文件夹校验、新建文件夹、新建笔记目录树 + 内联 Beta 子文件夹、文件夹重命名/链接迁移、移动、复制路径、回收站删除/恢复、重命名标题同步、键盘菜单。
5. **R4 图谱**：真实节点/边、悬停提示/邻居/淡化、选择 Inspector、滚轮缩放、拖节点、平移、搜索、设置与持久化、过滤与减少动效、键盘、双击打开、局部图谱。
6. **R5 回归**：PDF.js 真实 canvas、OCR 真实 consent + `model_derived`、图片/TXT/DOCX 阅读器、Review Center、Backup/Cutover 视图、1600/1280/960 × 浅/深色无横向溢出且模式按钮可见、最终 reconcile 与节点计数。
7. **结束条件**：`passed=true`、`errors=[]`、`runtime_head` 等于被测提交 `a049d37b7d8efba2edd431c30ce320ea925b4997`。

## 截图

`v12-edit-light/dark-{1600x1000,1280x800,960x600}.png`（6）、`v12-read-light-1280.png`、`v12-graph-force-light-1280.png`、`v12-graph-light-1280.png`、`v12-new-note-created-edit-light-1280.png`、`v12-edit-light-1280.png`，共 11 张；真实 Electron 窗口截图，未使用 v0.3 原型截图冒充。

## 未覆盖

- Windows/Linux 真实 Electron 未运行。
- 真实外部 Provider 网络故障/限流；仅本地确定性 Provider。
- 第三方原生中文 IME 人工体验。
