# R5 Final 真实产品验收

## 结论

在最终候选源码构建的 Debug 二进制（`target/debug/leveler`，版本 `1.0.30 (d2abc9106990)`，SHA-256 `55becf50f4bc419e120ee47a09ecdb38a3a959eed617aeeaf2ed873d0f550e98`；产品源码树与 `c25db416` 相同，后者仅多 2 行验收脚本提示词；最终提交 `3bb72b9b` 仅等价 clippy 语法重构）上，使用隔离 HOME/Vault/State/Profile/workspace 与真实 DeepSeek Provider 完成真实 Electron Desktop（R5.1、R3、R4、R4.1）、真实 Obsidian 1.9.12、真实 TUI PTY、CLI 与 Coding Agent 回归。全部最终运行 **PASS**，`page_errors=[]`；未触碰用户真实 `~/.leveler` Vault/Memory、未替换安装二进制。

## 19 项验收覆盖映射

| # | 场景 | 覆盖路径与证据 | 结果 |
| --- | --- | --- | --- |
| 1 | 新建 Space | CLI `mindspace init`（R51/R3/R4/R4.1 脚本隔离创建）、CLI 测试 `init_reconcile_search_graph_health_rebuild_and_forget_end_to_end` | PASS |
| 2 | 新建和编辑 Markdown | R3 Desktop：新建 `00-Inbox/r3-manual-note.md`、编辑、修订；`notes_create_edit_conflict_revisions_restore_and_auto_commit_cli_contract` | PASS |
| 3 | 版本恢复 | R3 Desktop：恢复 `MANUAL_ONE` 为新的 revert revision；`mindspace_integration` 版本恢复事件 | PASS |
| 4 | AI 自动 Capture / Dream | R51/R3/R4/R4.1 真实 Coding Task 自动 Capture→Dream→Organizer Proposal；`mindspace_integration` capture/dream 闭环与重启恢复 | PASS |
| 5 | Proposal 审批与提交 | R51 真实提案批准/提交 → Vault；R3 证据/Diff/批准/提交；R4 文档提案；CAS/审批回归 | PASS |
| 6 | Attention 持久处理 | `mindspace_integration::r3_typed_user_note_edit_restore_read_remember_and_attention_roundtrip`、`r3_dream_defer_and_conflict_issues_persist...`、`mindspace_integration` attention 回归 | PASS |
| 7 | PDF 导入 | R4 Desktop：真实 PDF 导入/解析/预览/页码 Grounding；CLI assets tests；`r4_assets` PDF 提取 | PASS |
| 8 | 图片 / OCR | R4.1 Desktop：真实 PNG 同意弹窗 → OCR → 人工确认/修正/来源；`r41_visual`；TUI PTY；CLI visual tests | PASS |
| 9 | 扫描 PDF | R4.1 Desktop：扫描 PDF OCR + 文本层 PDF 跳过视觉模型 + `understand` 模式；R4 fixtures | PASS |
| 10 | Search / Recall | R51/R3/R4 新 Session 真实模型召回中英文代号；`search_and_index`、中文自然语言 fallback 回归 | PASS |
| 11 | Graph 真实关系 | R3 Desktop Graph（3 nodes）、`QueryMindSpaceGraph` API、关系回归 | PASS |
| 12 | Source Grounding | R4：证据跳转页码/来源引用；R4.1：模型派生结果与原件/人工确认区分/来源；`mindspace_assets`、`r4_assets` | PASS |
| 13 | Backup / Restore | R51 Desktop 创建/校验/恢复/displaced/索引重建；本轮 10 场景能力/CLI 测试（见 `backup-restore-final.md`） | PASS |
| 14 | Legacy Cutover / Rollback | R51 Desktop 启用/回滚/再启用/配置持久化；CLI cutover 测试；单一路由/fail-closed 回归 | PASS |
| 15 | 新 Session 真实记忆召回 | R51/R3/R4/R4.1 全部新 Session 真实模型回答；Disabled 对照 0/2 召回（R5.1） | PASS |
| 16 | Desktop 断线/重连 | R51/R3/R4/R4.1 `reload_persistence` + page_errors=[]；Desktop 连接完整性归属既有回归（main 已测） | PASS（现有证据；本轮未单独注入断连，见缺口） |
| 17 | TUI PTY 恢复 | `tui_r41_acceptance.py` 真实 PTY：15/15 PASS、`passed=true`、`requests=2`；知识空间/资源/视觉详情/Esc 关闭 | PASS |
| 18 | Obsidian 外部编辑与重启收敛 | `r51-obsidian-validation.mjs` 真实 Obsidian 1.9.12：26/26 checks PASS（含编辑/移动/删除/frontmatter/wikilink/Graph/幂等/重启/`.obsidian` 未改） | PASS |
| 19 | Coding Agent 回归 | `cargo test -p leveler-agent --lib`：788 PASS；TUI 3231+ tests；Runtime/Coding 未改 | PASS |

## 真实 Desktop 结果（最终候选构建）

### R5.1 维护/切启/用量闭环（`evidence/desktop-real/`）

- Space `sp_01mahbdq5z2h8np285s1q0yjwt`；代号 `LUMEN-MY02E0PC` / `VECTOR-MY02E0PC`；`passed=true`，`page_errors=[]`。
- 流程：Legacy 初始 → Desktop 启用 MindSpace → 真实中/英文回合 → 捕获/Dream/Organizer 提案 → 批准提交 Vault → 新 Session 召回两代号 → 创建备份/校验 → 修改 Vault 后恢复（替换/移位）→ displaced 保留 → Token/成本页 → 布局 1600×1000/1280×800/960×600 × 深浅主题 12 项溢出 `doc=0,page=0` → 回滚 → 再启用 → `reload_persistence=true`。
- 备份 `bk_1798026268_e3cb6cec6e0b`；恢复 displaced Vault `.../.r5-pre-restore-vault-op_01mahbf4wmnwef81ws1q2ya9fs-vault`（新唯一命名生效，事后新增笔记保留在 displaced 中，恢复后搜索重建可用）；Legacy sentinel 保留。
- 20 张截图位于 `evidence/desktop-real/`；早期迭代/失败证据保留在原处（不冒充最终结果）。

### R3 知识空间/提案/图谱/召回（`evidence/desktop-r3/`）

- Space `sp_01mahc20v19qh3a1h9gtscvrks`；代号 `ZEPHYR-MY02S9XJ` / `ORBIT-MY02S9XJ`。
- 新建/编辑/恢复 `00-Inbox/r3-manual-note.md`（2 revisions）；真实中文/英文 Coding Task → 提案（证据/可信级别/Diff 可见）→ 批准/提交 `01-Projects/R3真实验收代号与入口命令.md`（两代号均写入）→ 搜索命中 → Graph 3 nodes → 新 Session 中英文召回 `true` → `reload_persistence=true` → `legacy_memory_files=0`。
- 验收脚本迭代与失败证据：本轮多次运行真实 Provider 曾出现（a）一次回合长时间等待后超时（Provider 响应延迟）、（b）两次 Playwright 点击 `审批中心` 时页面后台刷新重渲染导致元素 detach/pointer intercept 超时（产品数据/事件无错误，失败截图 `r3-real-failure.png` 保留）、（c）模型把项目事实直接写入 Vault/工具导致 Organizer 不再需要创建提案（`proposals_seen` 仅 1 或 0）。对应处理：保留产品行为不改（脚本层将两条真实回合提示词明确为“不要修改文件/工具，只回复确认”，与 R5.1 lifecycle 提示一致）；最终运行 PASS。失败与迭代截图（不同 codename 文件）保留在证据目录，不隐藏。
- 旧 UI 整页重渲染导致的点击竞争未在 R5 Final 修改（属于 UI V1 设计范围，见 `ui-parallel-interface-contract.md`）；本轮未修改 Desktop UI 布局/样式。

### R4 PDF/文档 Source Grounding（`evidence/desktop-r4/`）

- Space `sp_01mahbhee5mfgabse0114pzpkn`；PDF 导入/解析/预览 `true`；真实 Organizer 2 proposals with lineage；提交 `04-Resources/部署手册-部署窗口.md`（含引用）；证据跳转页码 1；asset search 命中 page 1；新 Session 真实模型召回 `ALPHA_R4_PDF` 并给出 node/revision/source/page 引用；`legacy_memory_files=0`；`reload_persistence=true`；`page_errors=[]`。

### R4.1 视觉 OCR/理解/CAS（`evidence/desktop-r41/`）

- Space `sp_01mahbhtzkt77yjg6ppy7ptwym`；PNG 图片 OCR：同意弹窗展示模型、OCR 结果可见、人工确认生成笔记（保留原资产不变）、模型派生结果与人工确认分离、来源 lineage、搜索命中。
- 扫描 PDF OCR PASS；文本层 PDF 明确跳过视觉模型（banner 记录）；`understand` 模式 PASS；CAS stale hash 被拒绝并展示冲突且不覆盖双方内容；`note_reload_persistence=true` / `reload_persistence=true`；`legacy_memory_files=0`；`page_errors=[]`。
- 早期 PNG/PDF 不可用（Provider 不支持等）历史缺口已由真实 DeepSeek 视觉模型本轮通过。

## 真实 Obsidian（`evidence/obsidian/`）

- 真实 `/Applications/Obsidian.app` 1.9.12，隔离 `--user-data-dir` + HOME；`r51-obsidian-evidence.json`：`checks=26`、全部 `ok=true`、`passed=true`。
- 覆盖 MindSpace→Obsidian 可见、批量创建/编辑/移动/重命名/删除、未知 frontmatter 保留、CRLF/字节不重写、wikilink/附件解析、Graph View、重复 reconcile 幂等、循环写入保护、重启一致、`.obsidian` 配置 SHA-256 不变。
- 未覆盖社区插件生态、iCloud/Syncthing 同步、移动端 Obsidian（见 `release-gap-ledger.md`）。

## 真实 TUI PTY（`evidence/tui-pty.log`）

- 真实 PTY + 真实二进制 + 可控 OpenAI-compatible 多模态 fixture Provider（10s 延迟观察 running）；15/15 PASS，`passed=true`，`failed=[]`，`requests=2`。
- 覆盖 `/memory` 知识空间、Space 状态、资源列表（image + scanned PDF）、运行中/完成视觉行、模型与用量、页码来源、Esc 关闭、Provider 收到真实 image data URI。
- 临时目录在运行后清理，未触碰用户真实数据。

## CLI / 工程回归

- CLI MindSpace 5 个 test target 全部 PASS（含真实 SIGKILL visual runtime 恢复、Restore 真实进程终止恢复、Legacy memory write gate、cutover、backup/restore）。
- Coding Agent：`leveler-agent --lib` 788 PASS；Runtime/Coding 代码本轮未修改。
- Desktop 单元测试 422 PASS；ESLint/tsc/build PASS（R5.1 前维护层；本轮未改 UI 源码）。
- TUI 全量测试 3233 PASS（0 failed；44 ignored；58 targets）。

## 验收边界与未测

- 本轮仅 macOS arm64 本地 V1；Windows/Linux、正式打包安装、签名/发布、RC/Release 实验室 **NOT_TESTED**。
- Phase 6：24h Runtime Soak、3 自然日 Dogfood **DEFERRED / NOT_RUN**；100 对话/10 编码任务 A/B **NOT_RUN**。
- Desktop 断线/重连本轮仅由既有 reload/persistence 与历史连接完整性回归覆盖，未新增真实网络断开注入；如严格验收需专项后续。
- Desktop 首次初始化仍需 CLI/TOML；UI V1 重设计未验收（并行工作线）。
- 真实恶意 Prompt Injection/OCR 在线对抗、真实 ENOSPC/断电未做 OS 级注入。