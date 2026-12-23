# 旧 Desktop E2E 审计与迁移（UX-R6）

## 审计原则

旧 R3/R4/R4.1/R5.1 Desktop 验收脚本针对旧的聊天内嵌 `.knowledge-page` DOM 编写。架构修订后“知识空间”改为独立原生 MindSpace 窗口，旧脚本的页面选择器不再适用；但业务场景不能简单删除。本分支**保留所有旧脚本原文件**（不删除、不改写为假 PASS），审计其覆盖并把必须场景迁移到独立 MindSpace BrowserWindow 的真实 Electron 验收：

- `scripts/mindspace-ui-v1.mjs`：核心原生窗口、Workspace/Editor/CAS/Reader/OCR/Graph/Review/Inspector/R5.1 维护入口/响应式/生命周期（104 checks，真实 Electron）。
- `scripts/mindspace-ux-closure.mjs`：边缘状态、审核完整路径、Unknown 超时、Backup/Restore、Cutover/Rollback、外部未授权/缺失、Forget、OCR 失败、无 Vision、大标签/有界图谱（另见 closure-evidence.json）。

## 旧脚本覆盖与迁移映射

| 旧脚本 | 原业务覆盖 | 处理 | 新原生窗口覆盖证据 |
| --- | --- | --- | --- |
| `r3-knowledge-fixture.mjs` | 确定 SSE：导航、笔记新建/编辑/恢复、stale CAS、搜索、图谱、健康/布局、低风险自动提交、`/remember`、reload | 保留旧脚本（旧 DOM）；场景在新窗口覆盖/由既有 R5 Final 后端/真实 provider 证据继承 | 新窗口：acceptance 编辑/CAS/Revision/Graph/Explorer/Search；closure：Cutover/Rollback/Backup；R5 Final 已有 `/remember`/路由证据 |
| `r3-mindspace-real.mjs` | 真实 provider R3：笔记版本、提案审批提交、搜索/图谱、新会话召回 | 保留；真实外部 provider 不重复运行（本轮固定测试 SSE fixture） | acceptance 版编辑/提案审批提交/关系提交/source/graph；真实 provider recall 场景继承 R5 Final `real-product-acceptance.md` |
| `r3-attention-desktop.mjs` | Dream defer/conflict Attention：查看/结算/重开/忽略/重新评估、reload 持久 | 保留；迁移至新审核 UI | closure：defer/resume/reject、conflict keep/reassess、Attention close；acceptance：review applied/conflict |
| `r4-mindspace-real.mjs` | 真实 provider PDF 提案、页码来源、审批提交、search/jump、召回 | 保留 | acceptance：PDF.js 真实阅读、source deep link、asset proposal、approve/commit；R5 Final real-provider PDF recall 继承 |
| `r4-resource-fixture.mjs` | PDF/TXT/图片/DOCX 导入、原件/提取、proposal/source lineage、evidence jump、related、Forget、reload | 保留（旧 DOM）；不删除 | acceptance：四类阅读器/OCR/提案/证据/来源；closure：外部未授权→授权→原件缺失、Forget 托管原件移除、Inspector 关联 |
| `r41-mindspace-vision.mjs` | 真实 vision：PNG/扫描 PDF 同意、OCR/理解、文本层跳过、来源、CAS 冲突、reload | 保留；真实外部 vision provider 未重复 | acceptance：图片 OCR consent/model_derived/PDF 对照/冲突；closure：OCR 失败、无 Vision 模型、缺失原件；R5 Final 真实 vision 证据继承 |
| `r51-mindspace-desktop.mjs` | Legacy→UI 启用、Backup/Verify/Restore displaced、Usage、Rollback/Reapply、reload、多分辨率主题 | 保留；迁移维护操作到新窗口嵌入投影 | closure：Legacy 首页/维护两 tab、创建/校验备份、UI 新建笔记、恢复预检/应用/displaced 保留、回滚 Legacy/re-enable、工作区同步；acceptance：Usage/维护入口/响应式截图 |
| `r51-obsidian-validation.mjs` | 隔离 Obsidian 双向编辑/外部修改/恢复 | 保留（真实 Obsidian.app 专项） | acceptance：外部文件修改 watcher 收敛 + CAS 冲突不覆盖；新 UI 外部编辑与 Reactivation 不重跑真实 Obsidian.app，继承 R5 Final Obsidian 专项证据 |
| fixture/helper 文件：`r3-knowledge-fixture.mjs` 等自身 | 测试 fixture/启动辅助（非产品页面） | 保留不动 | 新产品路径由 `desktop-launch.mjs` 与两个新脚本复用 |

## 必须场景清单核对

| 场景 | 新原生窗口覆盖 |
| --- | --- |
| Backup / Verify / Restore preflight / Apply / displaced | closure_restore_applied / closure_restore_displaced_preserved（经新窗口嵌入维护 UI） |
| Cutover / Rollback / Reapply | closure_cutover_rollback / closure_cutover_reapply + closure_workspace_reflects_rollback |
| 编辑 / CAS / Revision | acceptance `controlled_editor_save`、`revision_*`、`cas_conflict_*`、`restored_frontmatter_remains_valid` |
| PDF / OCR / 图片 / DOCX / TXT | acceptance reader checks；closure OCR failure/no-vision/external missing |
| Graph global/local/source | acceptance graph checks；closure large graph bounded/degraded |
| Source deep link / return | acceptance `source_deep_link_opens_pdf`、`graph_source_node_opens_real_asset`、`toolbar_source_compare...` 更新为 Inspector 入口 |
| Forget | closure `edge_forget_asset`（托管原件与派生移除 + tab 关闭） |
| 未授权/权限状态 | closure `edge_external_unauthorized`、`edge_external_authorized_extract`、`edge_external_permission_revoked`、`edge_missing_external_original`、`edge_unauthorized_space_falls_back_safely` |
| Reconnect / unknown | acceptance 断线重连；closure 冻结 Bridge 触发审核动作 30s 超时结果未知、SIGKILL 后 UI 断线/新 Bridge 重连且不自动重放（`runtime_disconnect_visible`/`bridge_reconnect_restored`） |

## 局限

- 旧脚本未改写为兼容层，仍是历史文件，不应作为当前 UI 门禁直接运行；它们保留供业务覆盖追溯。
- 真实外部 Provider（DeepSeek 文本/vision）与真实 Obsidian.app 专项本轮未重复运行；本轮以确定测试 SSE fixture + 真实 Runtime/Electron 验证所有新窗口行为，外部 provider/Obsidian 具体证据继承 R5 Final 记录并在 final report 列明。
