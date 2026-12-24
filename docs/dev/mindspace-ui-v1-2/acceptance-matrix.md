# Final Gate Acceptance Matrix

## Final Gate

| Gate | 状态 | 证据 / 说明 |
| --- | --- | --- |
| V03_DESIGN_INHERITANCE | PASS | v0.3 原型/决策保留；正式实现覆盖模式、属性、自动保存、文件操作、图谱与响应式；视觉差异见 `visual-comparison.md`；用户视觉签署另列 PENDING |
| R5_UI_V11_INHERITANCE | PASS | 独立窗口、聊天保留、PDF/OCR/图片/TXT/DOCX、Review、Backup/Cutover 在 63 检查与 Rust 回归中通过 |
| BRANCH_ISOLATION | PASS | 实施在独立 worktree/branch；main/设计/其他任务未触碰；集成后清理实施 worktree |
| FRONTMATTER_SERDE_YAML | PASS | serde 零缩进 `mkp_relations` 解析 valid；`byte-checks.json`、10 单测、Electron |
| FRONTMATTER_LOSSLESS | PASS | 仅目标行/标题双写；relations/正文/注释/引号/CRLF 保留；SHA 证据 |
| FRONTMATTER_FAIL_CLOSED | PASS | 非法 YAML 无效态：编辑完整源码+警告、阅读只读原文+警告、字节不变 |
| MARKDOWN_COMMONMARK_GFM | PASS | 标题/列表/任务/引用/表格/代码/强调/删除线/链接/图片；13 单测 + Electron |
| MARKDOWN_RENDERER_SECURITY | PASS | DOM allowlist、原始 HTML 文本、危险协议拒绝、外链 noopener noreferrer、高亮白名单 |
| MARKDOWN_IMAGES_LINKS | PASS | data URL 图片/缺失占位/Lightbox；相对 md 保持阅读；Wikilink 缺失不创建；附件进入内部阅读器 |
| MARKDOWN_READING_QUALITY | PASS | 代码高亮/复制、表格滚动、TOC、查找、滚动恢复、长文档排版、无页面横向溢出 |
| DIRECT_EDITING | PASS | 默认进入编辑，单 CM6 文档，无另一份只读预览作为编辑替代 |
| LIVE_PREVIEW | PASS | 非激活行装饰样式，真实可编辑；源码/非法 YAML 回退正确 |
| INLINE_TITLE | PASS | 内联 title 同步 H1 + `mkp_title`，无重复标题 |
| PROPERTIES_EDITING | PASS | 折叠；托管只读；自定义 scalar/flow array 无损编辑；复杂字段源码入口 |
| IME_KEYBOARD_SELECTION | PASS | composition 路径、Undo/Redo、列表续行、格式浮条、受保护区；第三方 IME 逐版本未人工验证 |
| AUTOSAVE | PASS | 900ms 防抖/单飞/CAS；真实自动保存与空白/截断保护 |
| AUTOSAVE_CAS | PASS | 冲突不覆盖、两侧 diff、复制草稿、采纳基线；CAS 单测/Electron |
| AUTOSAVE_RECOVERY | PASS | 冲突草稿保留、重载确认、会话 localStorage 草稿快照；强杀窗口 <220ms 未注入测试 |
| REVISION_INTEGRITY | PASS | `expected_content_hash` + `expected_revision_id`，成功后推进本地基线；Runtime reconcile 正常 |
| FILE_CONTEXT_MENU | PASS | 文件/文件夹/背景菜单、键盘 ContextMenu/Shift+F10、Esc 恢复焦点 |
| CREATE_NOTE_WITH_PATH | PASS | 目标目录树、内联创建子文件夹并选中、默认当前/上下文目录 |
| CREATE_DIRECTORY | PASS | 非法名称校验、空目录投影、已存在/权限错误可见 |
| RENAME_MOVE | PASS | 笔记/目录重命名与移动、子树、路径/H1 同步、回滚、真实 UI + Rust |
| DELETE_RECOVERY | PASS | 移到 Vault 内回收站与 Forget 分离；笔记/目录恢复；原路径冲突拒绝 |
| LINK_IDENTITY_INTEGRITY | PASS | Node ID/Revision/Relation/Source 保持；根限定/相对链接迁移；Obsidian 往返 |
| FILE_PERMISSION_SAFETY | PASS | typed protocol -> Bridge -> IPC -> Rust authority；授权/路径/符号链接/受管资产 fail-closed |
| FORCE_DIRECTED_GRAPH | PASS | 真实数据确定性力导向；非静态矩形；无轮询重置 |
| GRAPH_HOVER_HIGHLIGHT | PASS | hover tooltip、邻居、淡化、标签显示、激活边 |
| GRAPH_ZOOM_PAN_DRAG | PASS | wheel zoom 0.25–4、pan、node drag without open；实测 |
| GLOBAL_LOCAL_GRAPH | PASS | 全局与局部焦点一阶邻居；真实 Electron + 10k |
| GRAPH_SETTINGS | PASS | 筛选、颜色组、标签模式、力学、减少动效、持久化与重布局 |
| GRAPH_10K_PERFORMANCE | PASS | 精确 10,000 节点；240/239 投影；13/13；44ms max lag；DOM 有界 |
| GRAPH_SOURCE_CORRECTNESS | PASS | 真实 Node/Relation/Wikilink/Source 语义投影，无伪造重要性；240 path 存在、typed edges |
| INDEPENDENT_WINDOW | PASS | 独立 BrowserWindow，2 windows 验收 |
| CHAT_PRESERVATION | PASS | 主聊天保留回复，不受 MindSpace 操作影响 |
| PDF_OCR_READER_REGRESSION | PASS | PDF.js canvas、无文本层 OCR 真实 consent + model_derived、图片/TXT/DOCX |
| REVIEW_REGRESSION | PASS | Review Center 渲染/空态交互验收 + Desktop 回归；未重跑完整 V1.1 多步审批 E2E（既有后端/Rust 回归通过） |
| BACKUP_CUTOVER_REGRESSION | PASS | Backup/Cutover 视图验收 + `r5_backup` 16 PASS |
| REAL_ELECTRON_ACCEPTANCE | PASS | 分支与 main 各 63/63，真实 Electron + Bridge + Runtime + 隔离环境 |
| OBSIDIAN_FILE_COMPATIBILITY | PASS | `obsidian_compat` 1 PASS + Runtime reconcile 无身份冲突 |
| OBSIDIAN_GUI | PASS | 隔离 Obsidian.app 1.9.12 真实 Properties/编辑/Wikilink/往返；4 截图 |
| GRAPHITE_RESPONSIVE | PASS | 1600/1280/960 × 浅/深色无横向溢出、工具栏模式按钮可见；真实截图 |
| UX_SIMPLIFICATION | PASS | 入口收敛/重复按钮移除/低频设置折叠/必要状态保留 |
| USER_VISUAL_SIGNOFF | PENDING | 自动化与截图完成；最终视觉签署由用户完成，未冒充 PASS |
| DESKTOP_REGRESSION | PASS | 462 unit PASS；build/lint/typecheck PASS |
| MINDSPACE_REGRESSION | PASS | 67 项受影响 MindSpace Rust 测试 + schema 3 + 10k 回归 PASS |
| LEGACY_MEMORY_REGRESSION | PASS | `leveler-memory --lib` 250 PASS |
| CODING_AGENT_REGRESSION | PASS | `leveler-coding-engine --lib` 110 PASS |
| ARCHITECTURE_GATE | PASS | xtask arch：50 packages / 64 rules / ratchet 0 / issues [] |
| OVERALL_UI_V12 | CLOSED | **限定 macOS 本地工程范围**：R1–R6 实现、真实验收、10k、Obsidian GUI、main 干净复验、清理均完成；`USER_VISUAL_SIGNOFF=PENDING`、Windows/Linux 与正式发布 NOT_GO |

## 独立报告

```text
LOCAL_MAIN_INTEGRATION      = PASS
FINAL_MAIN_VALIDATION       = PASS
UI_V12_CLEANUP              = PASS
RELEASE_READINESS           = NOT_GO
INSTALLED_VERSION_UPDATED   = NO
```

## 限定与未测项

- `USER_VISUAL_SIGNOFF = PENDING`；未做用户最终视觉确认。
- Windows/Linux 真实产品验收、正式安装、Release/RC 实验室门禁未测；`RELEASE_READINESS = NOT_GO`。
- 云 R6 多用户未进入；24h Soak / 3 天 Dogfood / 100/10 Token 矩阵沿用 DEFERRED/NOT_RUN。
- 回收站历史列表、跨 Space 目标目录、受管 Asset 移动/重命名、长表格固定表头未实现；已明确列出。
- Review/Backup/Cutover 本轮以真实 Electron 渲染/交互与 Rust 后端回归覆盖，未重跑 V1.1 全部旧多步脚本。
