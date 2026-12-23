# 旧 Desktop E2E 最终迁移审计

## 结论

旧 R3/R4/R4.1/R5.1/Attention 脚本定位的是已退役的聊天内嵌 `.knowledge-page` DOM，当前正式验收入口已经全部迁移到独立 MindSpace 原生窗口脚本；旧脚本原文件完整保留、不删除、不改写为假 PASS，也不在任何当前必跑入口（`package.json`、`.leveler/config.yaml` 或 README 正式命令）中执行。原有业务覆盖没有丢失：由 5 个正式独立窗口脚本 + Rust 集成测试承接，真实外部 Provider / Obsidian 专项沿用 R5 Final 记录。

## 当前正式入口（README 同步）

| 脚本 | 真实 Electron 检查数 | 证据目录 |
| --- | ---: | --- |
| `scripts/mindspace-ui-v1.mjs` | 104 | `evidence/real-electron/` |
| `scripts/mindspace-ux-closure.mjs` | 42 | `evidence/final-electron/` |
| `scripts/mindspace-attention-complete.mjs` | 20 | `evidence/final-integration/attention/` |
| `scripts/mindspace-graph-10k.mjs` | 13 | `evidence/final-integration/graph10k/` |
| `scripts/mindspace-final-visual.mjs` | 15 | `evidence/final-visual/` |

全部使用隔离 HOME/Vault/workspace + 本地测试 SSE Provider，不访问真实模型服务/home 配置。

## 旧脚本逐个映射

| 旧脚本 | 原业务覆盖 | 最终处理 | 等价新覆盖证据 |
| --- | --- | --- | --- |
| `r3-knowledge-fixture.mjs` | 确定性导航、笔记新建/编辑/恢复、stale CAS、搜索、图谱、健康/布局、低风险自动提交、`/remember`、reload | 保留历史文件；不复跑旧 DOM | acceptance：编辑/Revision/CAS/Graph/Explorer/Search/重启恢复；closure：Cutover/Rollback/Backup；R5 Final：路由/自动提交证据 |
| `r3-mindspace-real.mjs` | 真实 Provider：笔记版本、提案审批提交、搜索/图谱、新会话召回 | 保留历史文件；真实外部 Provider 本轮不重复 | acceptance/attention：编辑、审批/提交、关系、证据、图谱（fixture provider）；真实 Provider 文本/召回继承 R5 Final `real-product-acceptance.md` |
| `r3-attention-desktop.mjs` | Dream defer/conflict：查看/关闭/暂缓/重开/忽略/重新评估、reload 持久、冲突不覆盖 | 保留历史文件；迁移到新审核 UI | `attention-complete`：真实来源冲突、defer→reload→reopen→ignore、幂等与 stale 冲突、重新评估不绕过 Proposal、CAS 不覆盖、Unknown 不重放、断线权威重查（20 checks）；closure 原有 review/unknown 流程（42 checks） |
| `r4-mindspace-real.mjs` | 真实 Provider PDF 提案、页码来源、审批提交、search/jump、召回 | 保留历史文件 | acceptance：PDF.js 真阅读、source deep link、asset proposal、approve/commit；真实 Provider PDF 召回继承 R5 Final |
| `r4-resource-fixture.mjs` | PDF/TXT/图片/DOCX 导入、原件/提取、proposal/source lineage、证据跳转、related、Forget、reload | 保留历史文件 | acceptance：四类阅读器/OCR/提案/证据/来源；closure：外部未授权→授权→权限撤销/缺失、Forget 原件移除、Inspector；Rust `r4_assets`/`r41_visual` |
| `r41-mindspace-vision.mjs` | 真实 vision：PNG/扫描 PDF 同意、OCR/理解、文本层跳过、来源、CAS 冲突、reload | 保留历史文件；真实外部 vision 未重复 | acceptance：图片 OCR consent + `model_derived`；closure：OCR 失败/无 Vision/权限撤销；visual：扫描 PDF OCR 对照；Rust `mindspace_visual`；真实 vision 继承 R5 Final R4.1 |
| `r51-mindspace-desktop.mjs` | Legacy→启用、Backup/Verify/Restore displaced、Usage、Rollback/Reapply、reload、多分辨率主题 | 保留历史文件；维护操作迁移到新窗口嵌入维护投影 | closure：Legacy/disabled/未初始化、Backup 创建/校验/Restore/displaced、Rollback/Reapply、维护截图；acceptance：维护入口/Usage/响应式；Rust `mindspace_r51_maintenance`；真实 Provider R5.1 继承 R5 Final |
| `r51-obsidian-validation.mjs` | 隔离 Obsidian 双向编辑/外部修改/恢复 | 保留历史文件（真实 Obsidian 专项） | acceptance/closure：外部修改 watcher 收敛 + CAS 不覆盖；真实 Obsidian.app 继承 R5 Final（26/26） |
| `r3-knowledge-fixture.mjs` 等自身 helper/fixture | 测试夹具/启动辅助 | 保留不动 | 新入口复用 `desktop-launch.mjs` 与各自内联受控夹具 |

## 必须业务场景核对

| 场景 | 最终覆盖 |
| --- | --- |
| Backup / Verify / Restore preflight / Apply / displaced | closure `closure_backup_created`/`closure_backup_verified`/`closure_restore_applied`/`closure_restore_displaced_preserved` |
| Memory Cutover / Rollback / Reapply | closure `closure_cutover_rollback`/`closure_cutover_reapply`/`closure_workspace_reflects_rollback`；Rust `mindspace_r51_maintenance`/`mindspace_switch` |
| Markdown Revision / CAS | acceptance `controlled_editor_save`/`revision_restore`/`cas_conflict_*`/`conflict_adopt_*`；attention `attention_cas_conflict_not_overwritten` |
| PDF / OCR / 图片 / DOCX / TXT | acceptance 四类阅读器与 OCR；closure 失败/无 Vision/权限；visual 扫描 PDF OCR 对照 |
| Source / 证据跳转 | acceptance `source_deep_link_opens_pdf`；attention/visual 证据与原件跳转；closure 外部授权 |
| Graph global/local/搜索/过滤/10k | acceptance 全局/局部/来源；closure 305 节点有界降级；graph-10k 精确 10,000 节点真实 Electron |
| Forget | closure `edge_forget_asset`（托管原件与派生移除） |
| Space Permission | closure `edge_unauthorized_space_falls_back_safely` |
| Desktop Reconnect / Bridge | acceptance 断线重连；closure 冻结 Bridge、超时 unknown、SIGKILL 重连不重放；attention 断线后权威状态重查 |
| 独立窗口生命周期 | acceptance 双窗口互不干扰、关闭/重启、菜单打开、bounds/tabs/草稿恢复 |
| Attention 完整状态 | attention-complete 20 checks（defer/reload/reopen/ignore/idempotent/stale/reassess/approve/commit/applied/reject/conflicted/unknown/reconnect） |

## 当前入口可执行性

- 旧脚本仍在目录中保留原始内容与可追溯提交身份（本专项未修改任何旧脚本）。
- `products/codeleveler/desktop/README.md` 更新为五个当前正式入口及证据目录，并明确旧脚本为历史文件、不属于必跑入口；`package.json` 与 `.leveler/config.yaml` 未引用任何旧 DOM 脚本。
- 本轮最终产品证据均来自提交 `089a9999` 的干净源码构建（见 `final-integration-report.md` 与 `evidence/final-integration/validation/`）。

## 未验证与继承边界

- 真实外部 DeepSeek 文本/vision Provider 本轮未重新调用（fixture SSE provider 不等于真实外部 Provider）；沿用 R5 Final 真实 Provider 记录。
- 真实 Obsidian.app、Windows、Linux 未在本轮实机复跑；沿用 R5 Final 记录并保留 `NOT_TESTED`。
- 旧脚本本身无法在已退役 DOM 上执行，这一点如实保留，不作为覆盖失败或通过。