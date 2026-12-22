# MindSpace R4 — Document & Multimodal Knowledge Management 交付报告

## 结论

R4 已在隔离 worktree 完成实现、真实产品验收并 fast-forward 合入本地 `main`。文档/多模态资料管理链路已覆盖：受管/外部引用资产身份与哈希原件、持久化导入恢复、有界 PDF/DOCX/TXT/图片解析与页/段/表 grounding、单一索引搜索与 Agent Recall、宿主绑定证据的 Organizer 提案、Desktop「资料管理」/TUI/CLI/Obsidian 访问、权限隔离与 tombstone-first Forget/Suppression。

**范围明确的未实现/未验收项**：OCR 与图片视觉语义理解未实现，标记 `OCR_SUPPORT=NOT_TESTED`、`IMAGE_UNDERSTANDING=NOT_TESTED`；Windows/Linux 实机、真实 WebP GUI 渲染未验收；未执行 push/tag/release，未替换 `/opt/homebrew/bin/leveler`。因此 `OVERALL_R4=PASS`（在明确范围与 NOT_TESTED 披露前提下），Release 不属于本轮交付。

## 身份与集成

| 项 | 值 |
| --- | --- |
| 仓库 remote `origin` | `https://github.com/dengmengmian/CodeLeveler.git` |
| R4 Base main / tree | `7183ae83053f38d7dc52d8a62a287b3fbaecfbc9` / `d195dfa7eb885d2b1297c5ffa8aaff6c018476d8` |
| 开发分支 / worktree | `mindspace-r4` / `/Users/mengmian/Develop/app/CodeLeveler-mindspace-r4` |
| R3 继承核验 | R3 commits 为 base 祖先；`c54c5be7..7183ae83` 非 docs 改动数 = 0（纯文档） |
| R4 代码交付 commit / tree | `350d4cc5d11b5334061e696e6fe4da4fe1e52c97` / `a28d376d616bcb8c8bf837407134bb234c9ce6ea` |
| 集成方式 | 本地 `main` 从 `7183ae83` **fast-forward** 到 `350d4cc5`（非 force，无并行覆盖） |
| 最终文档/证据 commit | 本报告、`acceptance-matrix.md` 及最终 main 证据所在 docs-only commit（紧跟 `350d4cc5`，不改变源码树；最终 HEAD 见交付汇报 `git rev-parse HEAD`） |
| 最终二进制 | `/Users/mengmian/Develop/app/CodeLeveler/target/debug/leveler`，`1.0.30 (350d4cc5d11b)`，SHA-256 `64d6a241c5a0debc4857b13be6ecda169196bce9031b49941554f0dccf846a77`，312,738,088 bytes |
| 已上传/发布/安装替换 | 无：未 push、未 tag、未 release、未替换 Homebrew `leveler`；仅在本地构建与隔离验收 |

> 构建 provenance 说明：首次 main build 时因日志文件放在仓库白名单目录造成 `-dirty` 标记，已删除该未跟踪文件、touch `leveler-coding-core/build.rs` 重新从干净 main 构建，随后 `--version` 为无 dirty 的 `1.0.30 (350d4cc5d11b)`；最终测试周期重建的同一提交二进制经 Desktop/TUI smoke 实际使用。证据：`evidence/final-main-provenance.txt`、`evidence/final-main-build.log`。

## 实现范围

### 核心能力（`capabilities/leveler-mindspace`）

- **Asset identity/storage**：受管原件位于 `04-Resources/Assets/<ast_id>/<original_filename>`；外部引用仅存路径与 hash 元数据；`ast_`/`imp_`/`chk_` 确定性前缀；原始文件名保留；BLAKE3 hash 为完整性/去重/Forget 根；路径非身份。
- **持久化导入**：`asset_imports` journal；有界流式复制；staging/temp；每阶段 hash 校验；hard-link no-clobber 原子发布；解析/索引可恢复/重试；未知/失败显式；`recover_asset_imports` 覆盖中断复制、temp 完成未发布、已发布无 DB 行、解析失败、解析完成索引待处理、重复导入、删除崩溃、外部变化/缺失；`relocate_missing_assets` 按 size+hash 唯一匹配重定位。
- **解析**：真实文本层 PDF（逐页，页码 grounded；中文/英文/NFKC/CJK 归一化；扫描/加密/损坏显式）；DOCX（zip 安全限制、段落/标题/表格、无假页码）；TXT（UTF-8/UTF-16/BOM、非法编码显式、行号 locator）；PNG/JPEG/WebP 头元数据/尺寸与原件预览；统一 `partial`/`failed`/`text_unavailable`/`metadata_only` 状态，伪 OCR/视觉结果为零。
- **Source/证据/提案**：metadata Source + chunk Sources（page/paragraph/table/line locator）→ Observation → Organizer Proposal（有界片段，最多 8 chunks/8 KiB，凭据样式片段拒绝无模型请求）→ 既有审批/Commit Authority/Revision/Graph；模型输出 schema 拒绝自造 `asset_id/source_id/page`。
- **搜索/Recall**：唯一 `state.sqlite` 派生索引 `index.sqlite` 中新增 asset 表/独立 FTS5 表，复用 CJK 分词；内容+文件名+元数据匹配、Space 过滤、可用性实时检查；`recall_assets` → recall brief 的不可信文档证据段（带 asset/filename/kind/availability/page/locator/source/chunk）；索引可删重建。
- **Forget/隐私**：tombstone-first + hash/文本 suppression；原件删除前 hash 复核，失败 quarantine；外部引用原件不删除；Node Forget 不删共享原件；Source Forget 仅清理对应派生 chunk；重导入不复活已忘资产；多 Space 隔离；原文件默认不离开本机、不自动上传 Provider；FullAccess Shell 行为保持原样。

### 呈现与协议

- **协议**：minor 1.25→1.26（additive）；新增 8 命令、4 事件、Asset DTO/结果字段；`schemas/*.json` 重新生成并通过 schema 测试。
- **Desktop（Electron）**：知识空间新增「资料」tab（导入/登记外部引用/搜索/列表/详情/预览/片段/提案/相关节点/来源/重试/授权提取/遗忘确认）；明确区分原件预览与提取视图（DOCX 标明提取内容且无假页）；受控原生文件选择 + `security.cjs`/bridge 严格验证；Node/Proposal/Source 证据跳转回资料定位页/chunk；不直接访问 SQLite/Vault。
- **TUI / CLI**：TUI `/memory` 新增资料/搜索/详情/来源/相关视图与键盘导航；CLI `leveler mindspace assets <list|show|import|search|status|retry|extract|forget|verify>`，人类/JSON 输出，失败 exit 2；不绕过 Runtime。
- **Obsidian 兼容**：英文系统目录 `04-Resources/Assets/` 与中英文名；附件 wikilink 可解析；移动笔记保留 Node ID；移动原件后 reconcile 以 hash 重定位并保留 Asset/Source ID 与页 grounding；不修改 `.obsidian`。

## 真实验收摘要

| 验收 | 结果 | 证据 |
| --- | --- | --- |
| 基线（R4.0，main `7183ae83`） | PASS：mindspace、memory、app lib、integration、CLI、workspace check、arch | `evidence/baseline-r4.0.log` |
| 核心/集成测试（候选） | PASS：`r4_assets` 17/17、mindspace/memory/app/CLI/schema/TUI/workspace check/arch；1 次既有 watcher 测试时序竞态被发现并修正测试等待条件后 10/10 PASS | `evidence/r4-candidate-validation.log`、`evidence/watcher-stability-r4.log` |
| 真实 Provider Rust 测试（隔离 HOME/Vault） | PASS：真实 PDF→真实 Organizer 提案（1 个，Approval）→批准/提交（`04-Resources/R4真实验收手册摘录.md`）→真实新 Session Recall 回答 `ALPHA_R4_PDF` 第 1 页并给真实 asset/source/chunk | `evidence/real-provider-r4.log`、`evidence/real-provider-r4-usage.log` |
| 真实 Electron fixture（真实文件/隔离 HOME） | PASS：PDF/图片/DOCX 导入、PNG 64×48 原件预览、DOCX 提取视图、grounded 搜索、提案 lineage、证据跳转、提交、相关节点、遗忘删原件、reload 持久化 | `evidence/desktop-r4-fixture/` |
| 真实 Electron + 真实 Provider | PASS：真实 PDF→真实 Organizer 提案→批准/提交（`04-Resources/部署与回滚手册摘录.md`）→证据跳转第 1 页→搜索第 1 页→新 Session 真实回答第 1 页→reload；legacy memory 0 文件 | `evidence/desktop-real/r4-real-evidence.json`、截图 |
| 真实 TUI PTY | PASS 11/11：资料计数、parsed/text_unavailable 列表、页 grounding 详情、source lineage、搜索 p.1、Esc 恢复 | `evidence/tui-pty-r4.log` |
| 真实隔离 Obsidian | PASS：附件 wikilink、笔记移动保持 Node ID、移动 PDF 后按 hash 重定位保持 Asset/Source/page grounding、`.obsidian` 不被修改 | `evidence/obsidian-r4-run.log`、`evidence/obsidian-r4/` |
| 性能/成本基线 | PASS（debug 参考数据）：单文件导入 29–75ms（~33–50MB RSS）；20 页 PDF 116ms；大 TXT 373ms partial；搜索中位数 ~18–30ms；dedup 5 次 Vault 新增 0 bytes；真实 Provider usage 见报告 | `evidence/performance-r4.json`、`performance-and-cost.md` |
| 最终 main（`350d4cc5`）回归 | PASS、exit 全 0：mindspace/memory/app lib/app 集成/CLI/schema/TUI 1980 passed (23 ignored)/workspace all-targets check/arch 50 packages+64 rules+0 ratchet | `evidence/final-main-validation.log` |
| 最终 main 产品 smoke | PASS：Desktop fixture（真实 Electron + main bin，`passed=true`、`page_errors=[]`）；TUI PTY 11/11 | `evidence/final-main-desktop/`、`evidence/final-main-tui-pty.log` |

## 失败、修复与未验证项

1. **候选首轮 `mindspace_watcher` 失败**：`watcher_reconciles_external_edits_debounces_and_ignores_self_writes` 在节点已 adoption/burst 已收敛后立即检查 watcher status，而 `reconcile` 在提交节点后还会执行资产恢复/重定位，状态计数晚于可见节点变化，造成原有测试竞态。修复等待条件同时等待 reconcile 状态完成（断言语义不弱化）；随后 10/10 与最终 main 通过。首轮失败日志保留于 `evidence/r4-candidate-validation.log`，未隐藏。
2. **OCR_SUPPORT / IMAGE_UNDERSTANDING = NOT_TESTED**：未实现 OCR/视觉模型理解，扫描 PDF 显式 `text_unavailable`，图片仅 metadata/原件预览并明确未执行理解；不伪造文本或理解结果。
3. **WebP 真实 GUI 渲染、Windows/Linux Desktop、真实发布安装**：未验证/未执行。WebP 解析器头/尺寸有单测，真实 GUI 图片预览验收使用 PNG/JPEG；没有在用户真实 HOME/Vault、真实私有文档或已安装 Homebrew 二进制上测试；没有 push/tag/release。
4. **取消命令**：R4 未暴露异步导入取消（`cancellation=NOT_EXPOSED`）；中断复制由 journal 恢复覆盖，不伪造取消成功。
5. **FullAccess Shell**：按任务要求保持既有行为，未修改 Runtime Sandbox、Permission Mode、Shell 解析器或系统挂载策略；不作为 R4 新阻塞。
6. **最终 docs commit**：本报告与最终 main 证据提交位于代码提交 `350d4cc5` 之后的 docs-only commit；该提交不改变源码树，最终 main HEAD 以交付汇报为准。
7. **收尾**：一致性检查确认 R4 worktree 无未合并改动后删除隔离 worktree，并仅删除已完全合入的 `mindspace-r4` 分支；未触碰其他 worktree/用户数据；临时 HOME/Vault/fixture 测试目录已清理。

## 交付文档索引

- [`README.md`](README.md)
- [`acceptance-matrix.md`](acceptance-matrix.md)
- [`asset-source-contract.md`](asset-source-contract.md)
- [`import-storage-consistency.md`](import-storage-consistency.md)
- [`document-parsers.md`](document-parsers.md)
- [`pdf-page-grounding.md`](pdf-page-grounding.md)
- [`image-processing.md`](image-processing.md)
- [`source-lineage.md`](source-lineage.md)
- [`search-and-recall.md`](search-and-recall.md)
- [`desktop-resource-management.md`](desktop-resource-management.md)
- [`privacy-and-forget.md`](privacy-and-forget.md)
- [`performance-and-cost.md`](performance-and-cost.md)
- [`real-provider-acceptance.md`](real-provider-acceptance.md)
- [`real-desktop-acceptance.md`](real-desktop-acceptance.md)
- [`legacy-regression.md`](legacy-regression.md)
- [`r5-readiness.md`](r5-readiness.md)
- [`implementation-ledger.md`](implementation-ledger.md)
- `evidence/`（日志、JSON、截图、fixtures manifest、最终 main 证据）

## 对任务 14 项交付问答的对应

| # | 问题主题 | 结论 |
| --- | --- | --- |
| 1 | 实际完成的需求范围 | 完成 R4.0–R4.9 全部可执行范围；OCR/视觉理解按“可选，未实现明确 NOT_TESTED”处理 |
| 2 | 真实仓库/分支/worktree/commit | remote `github.com/dengmengmian/CodeLeveler.git`；base `7183ae83`；分支 `mindspace-r4` 隔离 worktree；代码提交 `350d4cc5`；docs-only 收尾提交见最终汇报 |
| 3 | R3 继承与隔离 | R3 commits 为祖先，R3 后 base diff 仅 docs；不触碰既有 worktree/真实 Vault/Homebrew 安装 |
| 4 | 资产身份与存储 | `ast_` ID 与路径解耦，原件受管/外部引用，原文件名保留，hash 去重/校验/移动重定位 |
| 5 | 导入一致性与恢复 | journal + 有界流式复制 + 临时/原子发布 + 每阶段 hash 校验；中断/无 DB 行/失败/重复/删除崩溃恢复测试通过 |
| 6 | 解析与 grounding | PDF 页、DOCX 段/标题/表、TXT 行、图片元数据；扫描/加密/损坏/不支持显式；无假 OCR/页/文本 |
| 7 | Source/模型边界 | 宿主构造 metadata+chunk Source/Observation/locator；模型仅决策/提证据 ID；拒绝自造 asset/source/page；凭据样式片段不发送 |
| 8 | 搜索与 Recall | 复用单一 index.sqlite FTS5+CJK；内容/文件名/元数据、page/locator、Space 过滤、可用性、可重建；Recall 不可信数据段带来源 |
| 9 | Desktop/TUI/CLI/Obsidian | 资料 tab 完整交互与原件/提取视图；证据跳转；TUI 资料视图；CLI 全命令；Obsidian 附件/移动身份；无直接 DB 访问 |
| 10 | 权限与隐私/Forget | Space 隔离、路径/控制字符/大小/symlink/zip 限制、tombstone-first、hash 复核删除/quarantine、共享保护、抑制防复活、外部文件不删 |
| 11 | 真实 Provider 验收 | DeepSeek 真实提案/审批/提交/搜索/新 Session Recall PASS；usage 与来源证据落盘；仅显式提案发送有界片段 |
| 12 | 真实产品验收 | 真实 Electron fixture + 真实 Electron Provider + 真实 TUI PTY 11/11 + 真实隔离 Obsidian 全 PASS；最终 main Desktop/TUI smoke PASS |
| 13 | 性能、成本与 R5 | debug 基线数据完整，单文件几十~百毫秒、搜索 ~20ms、dedup 0 增量；记录真实 token usage；R5 候选与不变量见 `r5-readiness.md` |
| 14 | 验证/失败/NOT_TESTED/清理 | 回归全绿、失败修复 10/10；OCR/视觉/Windows/Linux/WebP GUI/发布安装等 NOT_TESTED 已列；worktree 与合并分支收尾清理，详见最终汇报 |
