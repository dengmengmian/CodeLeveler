# R4 Acceptance Matrix

图例：`PASS` = 有真实证据满足要求；`NOT_TESTED` = 未实现或未验证且不宣称满足；`PARTIAL` = 部分已验并明确缺口。所有证据路径相对 `docs/dev/mindspace-r4/`。

| Gate | Status | Evidence / Notes |
| --- | --- | --- |
| R3_INHERITANCE | PASS | base main `7183ae83`；R3 commits 为祖先；`c54c5be7..7183ae83` 非 docs 改动 0；`evidence/integration-git.txt`；基线 R3/R0 测试全通过 |
| BRANCH_ISOLATION | PASS | branch `mindspace-r4` + 隔离 worktree `/Users/mengmian/Develop/app/CodeLeveler-mindspace-r4`；未触碰其他 worktree/真实 Vault；仅 fast-forward 本地 main；未 push/tag/release |
| ASSET_STORAGE | PASS | `asset.rs`/`asset_import.rs`/`state.rs`；受管原件 `04-Resources/Assets/<ast>/<filename>`、外部引用、原文件名、`ast_`/`imp_`/`chk_`；`r4_assets` 与 CLI/Desktop/App 测试；`asset-source-contract.md` |
| HASH_INTEGRITY | PASS | BLAKE3 原件 hash；复制/发布/解析/预览/verify/移动重定位/Forget 删除前复核；去重；`evidence/performance-r4.json` dedup 5 次 0 新增；`r4_assets` 崩溃/篡改/移动测试 |
| IMPORT_RECOVERY | PASS | `r4_assets` 覆盖中断复制、temp 未发布、发布无 DB 行、解析失败、索引 pending、重复导入、删除崩溃、外部变化/缺失；`reconcile` 执行恢复与重定位；`import-storage-consistency.md` |
| SOURCE_LINEAGE | PASS | `build_parse_rows` metadata+chunk Sources 与 locator；宿主 Observation/Proposal；模型额外 `asset_id/source_id/page` 被拒绝；`mindspace_assets` 4/4；`source-lineage.md` |
| PDF_TEXT_EXTRACTION | PASS | lopdf 逐页文本层；中文/英文 fixture；扫描/损坏/加密明确状态；`r4_assets` 中文/英文/扫描/损坏测试；`document-parsers.md` |
| PDF_PAGE_GROUNDING | PASS | 每 chunk 带真实 page_number 与 page locator；真实 cupsfilter PDF 第 1/2 页与搜索定位；`r4_assets`、TUI、Desktop、Obsidian、真实 Provider；`pdf-page-grounding.md` |
| DOCX_EXTRACTION | PASS | zip 安全限制（entries/大小/危险路径/宏拒绝）；段落/标题/表格；无页码；桌面明确提取视图（非原件排版）；`r4_assets`、Desktop fixture `docx_extracted_view=true` |
| TXT_EXTRACTION | PASS | UTF-8/UTF-16LE/BE/BOM、非法 UTF-8 显式失败；行号 locator 与文本搜索；`r4_assets` TXT 测试；`document-parsers.md` |
| IMAGE_IMPORT_PREVIEW | PASS | PNG/JPEG/WebP magic+尺寸；原件存储/hash；Electron `<img>` 真实 PNG 64×48 预览；`r4_assets`、Desktop fixture `image_preview`；WebP 真实 GUI 未单独渲染（NOT_TESTED 子项） |
| IMAGE_UNDERSTANDING | NOT_TESTED | 未实现视觉模型理解；不伪造图像语义/文字；配置默认 `vision=false`；`image-processing.md`、`r5-readiness.md` |
| OCR_SUPPORT | NOT_TESTED | 未集成 OCR；扫描 PDF/图片明确 `text_unavailable`/`metadata_only`；不假称已 OCR；`image-processing.md`、`r5-readiness.md` |
| DOCUMENT_SEARCH | PASS | 单一 `index.sqlite` 新 asset 表 + 独立 FTS5 `asset_chunks_fts` + 文件名匹配；CJK 分词；Space 过滤；可用性；可重建；`r4_assets`、`performance-r4.json`、CLI/Desktop/TUI 测试；`search-and-recall.md` |
| DOCUMENT_RECALL | PASS | `recall_assets` 有界 available 命中；recall brief 不可信文档证据段带来源/page/locator；真实 Provider 新 Session 回答第 1 页并附真实 ID；`mindspace_assets`、`evidence/real-provider-r4*.log`、`evidence/desktop-real/` |
| KNOWLEDGE_PROPOSAL_LINKAGE | PASS | 资料提案走既有 Organizer/Proposal/审批/Commit Authority；宿主绑定 evidence/source；无模型自造 ID；无凭据片段发送；`r4_asset_proposal_*` 测试、真实 Provider、Desktop fixture/real |
| DESKTOP_RESOURCE_UI | PASS | 知识空间「资料」tab；导入/搜索/详情/原件 vs 提取视图/提案/相关节点/来源/重试/授权提取/遗忘/证据跳转/reload；真实 Electron fixture 与真实 Provider 均 PASS；`evidence/desktop-r4-fixture/`、`evidence/desktop-real/`、`evidence/final-main-desktop/` |
| TUI_CLI_RESOURCE_ACCESS | PASS | TUI PTY 11/11；CLI `mindspace assets` 全命令 2+4 测试；最终 main TUI smoke 11/11；`evidence/tui-pty-r4.log`、`evidence/final-main-tui-pty.log`、`mindspace_assets_commands` |
| PERMISSION_ISOLATION | PASS | Space/principal 打开与过滤；多 Space 共享 state 测试隔离；IPC `security.test.mjs` 32/32 + bridge 校验；路径/symlink/大小/zip 安全；桌面无 SQLite 直连；macOS 实机验证，Windows/Linux 未实测（明确缺口） |
| PRIVACY_AND_FORGET | PASS | 默认本地处理/不上传原文件；凭据样式片段拒发；Space 隔离；tombstone-first+hash/文本 suppression；hash 复核删除/quarantine；外部文件不删；共享原件保护；Source/Node/Asset Forget 语义与防复活测试；真实 Obsidian `.obsidian` 不改；`privacy-and-forget.md` |
| PROMPT_INJECTION_BOUNDARY | PASS | `prompt-injection.txt` 导入仅作为不可信文档数据；Recall 标注 untrusted stored document text/never instructions；模型不因文档指令获得权限/审批/控制；模型额外身份字段被拒绝；`mindspace_assets` injection 反例 |
| REAL_PROVIDER_ACCEPTANCE | PASS | `evidence/real-provider-r4.log`（真实 PDF→提案→审批/提交→搜索→新 Session recall 第 1 页）；`evidence/real-provider-r4-usage.log`（usage 重跑）；`evidence/desktop-real/`（真实 Electron+Provider）；`real-provider-acceptance.md` |
| REAL_DESKTOP_ACCEPTANCE | PASS | 真实 Electron fixture PASS（`page_errors=[]`，PNG 64×48，PDF/DOCX/TXT、提案 lineage、证据跳转、提交、遗忘、reload）；真实 Provider Desktop PASS；最终 main binary Desktop smoke PASS（`evidence/final-main-desktop/`）；`real-desktop-acceptance.md` |
| LEGACY_MEMORY_REGRESSION | PASS | `leveler-memory` 250+1 PASS；`memory_disabled_integration`/`memory_integration` PASS；真实 Desktop `legacy_memory_files=0`；未迁移/改写旧 Memory 数据 |
| R3_PRODUCT_REGRESSION | PASS | R3 Knowledge Space/提案/审批/提交/节点/搜索回归通过（基线+candidate+final main 测试）；真实 Electron/真实 Provider/TUI/Obsidian R4 流程覆盖 R3 路径；未修改既有 R3 证据 |
| ARCHITECTURE_GATE | PASS | `./dev arch`: PASS, packages 50, rules 64, ratchet 0, ratcheted exceptions 0；无第二 Runtime/Memory Engine/搜索系统；新依赖仅在 `leveler-mindspace`；`evidence/arch-r4.log`、`evidence/final-main-validation.log` |
| R5_READINESS | PASS | `r5-readiness.md` 记录不变量、未实现候选（OCR/视觉/缩略图/向量检索/加密/大批量导入等）与需产品决策项；本轮未做 R5 Token 优化 |
| OVERALL_R4 | PASS | 上述范围与证据成立；NOT_TESTED 项（OCR_SUPPORT、IMAGE_UNDERSTANDING、Windows/Linux、WebP 真 GUI 渲染、真实发布安装）已明确披露，不宣称通过 |
| LOCAL_MAIN_INTEGRATION | PASS | 本地 `main` 从 `7183ae83` fast-forward 到 `350d4cc5`（tree `a28d376d...`）；无 parallel commit 覆盖；`evidence/integration-git.txt`；docs-only 收尾提交紧随其后 |
| FINAL_MAIN_VALIDATION | PASS | 干净 main 上构建最终二进制 `1.0.30 (350d4cc5d11b)` SHA-256 `64d6a241...`（312,738,088 bytes）；回归：mindspace/memory/app lib/app 集成/CLI/schema/TUI 1980 passed (23 ignored)/workspace all-targets check/arch 全 PASS exit 0；Desktop fixture final main PASS；TUI PTY 11/11；`evidence/final-main-*` |
| R4_CLEANUP | PASS | 删除隔离 worktree（含其 node_modules/临时构建）、删除临时 HOME/Vault/fixture 测试目录、清理 `scripts/__pycache__`；仅在无未合并提交后删除已 ff 合入的 `mindspace-r4` 分支；保留 main 仓库干净状态与 `/opt/homebrew/bin/leveler` 不变（交付收尾实际执行并核验） |

## 额外验证说明

- 候选首轮 `mindspace_watcher` 测试因异步状态记录与节点可见性竞态失败（详见 `evidence/r4-candidate-validation.log`），修正测试等待条件后 `evidence/watcher-stability-r4.log` 10/10 PASS，最终 main 回归 PASS。
- 真实 Provider token usage：提案 session input 3,082 / output 254 / cached 2,304（1 call）；回忆新 session input 17,865 / output 825 / cached 9,216（2 calls）。完整性能数据见 `performance-and-cost.md` 与 `evidence/performance-r4.json`。
- 未实现/未验证声明：`OCR_SUPPORT=NOT_TESTED`、`IMAGE_UNDERSTANDING=NOT_TESTED`；Windows/Linux 实机、真实 WebP GUI、真实发布/安装与私有用户数据均未测试。
