# Implementation Ledger（R4）

## 1. 基线与隔离

- Base local main: `7183ae83053f38d7dc52d8a62a287b3fbaecfbc9`（tree `d195dfa7eb885d2b1297c5ffa8aaff6c018476d8`）；R3 交付 commit 均为祖先，`c54c5be7..7183ae83` 仅文档改动（已核验）。
- 开发在隔离 worktree `/Users/mengmian/Develop/app/CodeLeveler-mindspace-r4`，branch `mindspace-r4`；所有 R4 修改、构建、真实 PROVIDER/Desktop/TUI/Obsidian/性能验收均在该 worktree 与隔离 HOME/Vault 下完成。
- 禁止/未执行：不 push、不 tag、不 release、不替换 `/opt/homebrew/bin/leveler`、不触碰用户真实 Vault/私人文档/其他 worktree、不迁移旧 Memory 数据、不提前合入未验收功能、不引入第二 Runtime/Memory Engine、保持 FullAccess Shell 原行为。

## 2. 新增与修改（按责任层）

### 2.1 领域能力 `capabilities/leveler-mindspace`

| 文件 | 变更 |
| --- | --- |
| `Cargo.toml` / `Cargo.lock` | 新依赖 `lopdf 0.48`（default-features=false）、`zip 6`（deflate/flate2）、`flate2 1.1`（rust_backend）、`quick-xml 0.41`；仅 MindSpace 层使用 |
| `src/asset.rs`（新） | Asset 模型（`ast_`）、AssetImport（`imp_`）、AssetChunk（`chk_`）、Source link/locator、状态枚举、预览/搜索结果类型；文件名/相对路径验证；有界流式复制与哈希校验、`build_parse_rows`（metadata Source + chunk Sources + grounded locator）、原件存储检查；上限常量（64MiB、512 chunks、4M chars、2000 pages、8MiB 预览） |
| `src/parse.rs`（新） | 真实 magic/格式识别；PDF 文本层逐页提取与 NFKC/CJK 规范/页内文本归一化；DOCX zip 安全限制 + quick-xml 段落/标题/表格（无假页码）；TXT UTF-8/UTF-16 严格解码与行号；图片头尺寸元数据（PNG/JPEG/WebP）；解析 `catch_unwind`；扫描/加密/损坏/不支持显式状态；不实现 OCR/视觉，不伪造理解 |
| `src/asset_import.rs`（新） | `import_asset_file` 流式复制→hash 校验→suppression 检查→去重→原子发布（hard-link no-clobber）→asset 行→parse/index finalize；外部引用登记/授权提取/变化检测；`retry_asset_parse`；`inspect/get/list/verify`；`asset_chunks`；`asset_preview`（原件受限预览 + 提取 chunks + 相关节点）；`search_assets`（FTS5 内容 + 文件名 + 可用性）；`recall_assets`；`forget_asset`/tombstone 完成（hash 校验后删除、失败 quarantine、索引/source 清理、抑制）；`recover_asset_imports`（staging/临时/已发布/待解析/待索引/失败显式恢复）；`relocate_missing_assets`（按大小+hash 唯一匹配，有界 50k） |
| `src/state.rs` | 新表 `assets`、`asset_imports`、`asset_chunks`、`asset_sources` 及索引；asset/import/chunk CRUD、find active by hash、原子 `apply_asset_parse_result`（替换+supersede 旧 source）、source 关联/反向查询/清理、`forget_asset_derived`、locator scrub、artifact_ref 更新 |
| `src/index.rs` | 同一 `index.sqlite` 增 `asset_index`/`asset_chunks_index`/`asset_chunks_fts`（独立 FTS 表）；`sync_asset`、`remove_asset`、`remove_asset_chunk`、`search_asset_chunks`；`open_existing` 幂等补建表；rebuild 支持 assets |
| `src/service.rs` | `reconcile` 在既有 reconcile 后执行 `recover_asset_imports` 与 `relocate_missing_assets`（失败写 warning）；`lease_duration` 复用给导入/遗忘短租约；rebuild 包含 assets |
| `src/forget.rs` | Source Forget 时若为 asset chunk 一并移除派生 chunk/index 并 suppression；tombstone 完成支持 `target_kind="asset"`：hash 校验删除/quarantine 原件、移除 asset 索引、清理 node source refs、audit |
| `src/ids.rs` | 新 ID 前缀 `ast`、`imp`、`chk` |
| `tests/r4_assets.rs`（新） | 17 个真实文件集成测试：PDF 中文/英文/页定位、DOCX 段落/标题/表/无假页、TXT UTF8/UTF16/非法、图片格式、去重/不覆盖、5 类崩溃窗口恢复、Forget+防复活、Node/共享原件保护、Source 局部 Forget、外部引用流、扫描/损坏/不支持/symlink/超限、长文档 partial、移动重定位、多 Space 隔离、真实 cupsfilter fixtures |

### 2.2 协议 `products/codeleveler/leveler-client-protocol`

- `mindspace.rs`：新增 Asset 列表/详情/chunk/搜索 DTO；状态 counts 增 `assets/assets_failed`；index 增 `indexed_assets`；ActionResult 增 asset/dedup/preview/related 等字段。
- `command.rs`/`event.rs`：新增 8 个 R4 命令（Import/List/Read/Search/Retry/Extract/Forget/Propose MindSpaceAsset）与 4 个事件（AssetsLoaded/AssetLoaded/AssetSearchLoaded/AssetProposalFinished），`session_id()` 全量覆盖。
- `version.rs`：协议 minor 1.25 -> 1.26（additive）；更新 golden JSON。
- `schemas/*.json`：通过 schema export 重新生成（client_command/runtime_event/ui_session_snapshot）。
- 新增测试/既有 schema 测试 3 项 PASS。

### 2.3 应用 Runtime `products/codeleveler/leveler-app`

| 文件 | 变更 |
| --- | --- |
| `src/mindspace/asset.rs`（新） | Runtime 命令实现：list/read/search/import/retry/extract/forget；资料知识提案：确定性 operation/proposal 身份、有界片段选择、凭据样式检查（`ensure_no_secret`）、复用既有 Organizer 模型协议与 Proposal/Commit Authority；宿主构造 Observation/evidence，模型仅返回 decision/evidence；拒绝模型附加 source_id/asset_id/page；审批/提交沿用既有路径；Audit |
| `src/mindspace/projection.rs` | Asset summary/detail/page/search 投影；预览模式 original/extracted_text/unavailable/authorization_required（原件仅 PDF/Image/Text 且在授权/哈希验证后返回 base64，DOCX 明确提取视图）；counts/index 健康；health findings 覆盖原件缺失/变化/外部变化/解析失败/索引缺失 |
| `src/mindspace/recall.rs` | Recall 增加 `recall_assets_with_fallback`；“MindSpace document evidence” 段落带不可信数据声明 + asset/filename/kind/availability/page/paragraph/table/line/chunk/source；受预算限制，不注入完整文档 |
| `src/mindspace/interactive.rs` | 8 个新命令的输入验证、异步 spawn_blocking/任务、事件发布、错误映射、proposal 任务互斥（`try_claim_reassessment_task`）、取消安全/未知状态处理 |
| `src/mindspace/watcher.rs` | 过滤保留 `Assets` 下允许扩展名的资产事件，支持 reconcile 校验/重定位；已有 markdown/目录/self-write 逻辑保持 |
| `src/mindspace/mod.rs` | 挂载 `asset` 模块 |
| `tests/mindspace_assets.rs`（新） | 4 个 App 测试：命令导入/列表/搜索/读/忘；Proposal 宿主绑定证据+审批提交+related+recall；凭据样式证据拒绝且无模型请求；拒绝模型自造 asset/page/source 字段 |
| `tests/mindspace_assets_real_provider.rs`（新，ignored） | 真实 DeepSeek Provider 提案→审批→提交→搜索→新 Session Recall 集成测试（结果见 real-provider-acceptance.md） |
| `tests/mindspace_watcher.rs` | 将外部文件 adoption 与 burst convergence 的等待条件改为同时等待 reconcile 状态完成，消除 watcher 异步状态记录与断言竞态（原测试断言语义不弱化）；5 次中复现的 1 次竞态后 10/10 通过 |

### 2.4 CLI / Bridge `products/codeleveler/leveler-cli`

- `src/cli.rs` / `src/mindspace_cmd.rs`：`leveler mindspace assets <list|show|import|search|status|retry|extract|forget|verify>`；`--json` 与人类输出；import/verify 失败明确 exit code 2；状态包含索引 asset 行数；外部引用 `--reference-only/--external` 流程；不直接读 state.sqlite。
- `src/desktop_bridge.rs`：新增命令白名单校验（ID/hash/limit/offset/path absolute/control chars/path bytes/booleans）；不绕过 Runtime 授权。
- `tests/mindspace_assets_commands.rs`（新）：2 个进程级测试覆盖 help/import/list/show/search/status/verify/retry/forget + 外部引用流。

### 2.5 TUI `products/codeleveler/leveler-tui`

- `i18n.rs`：资料 tab/标题/footer 中英文。
- `mindspace.rs`：Resources tab（第 4 tab）、列表/搜索/详情/来源/相关节点渲染、键盘（4、/、Enter、Esc、滚动、Tab）、query_id 请求/事件、项目计数与空/错误/加载态；单元测试 `resources_tab_renders_assets_search_and_grounded_detail`。
- `reducer/runtime_apply.rs`：将新事件转发到 MindSpace。
- 真实 PTY 验收脚本 `docs/dev/mindspace-r4/tui_r4_acceptance.py` 11/11 PASS。

### 2.6 Desktop `products/codeleveler/desktop`

- `src/main.cjs`：受控原生文件选择 IPC `desktop:mindspace-asset`。
- `src/preload.cjs`：暴露 `chooseMindspaceAsset`。
- `src/security.cjs`：白名单新增 8 命令 + 严格参数验证（exact keys/session_id 一致性/长度/路径/布尔）；envelope 校验扩展。
- `src/knowledge.mjs`：资料 tab + 列表/搜索/详情（原件 vs 提取视图、DOCX 提取标识、chunks、元数据、提案 focus/按钮/状态、来源、相关节点、重试/授权提取/遗忘确认、可用性）；Node/Proposal 证据行 `打开原件` 跳转高亮对应页 chunk；reload/连接/事件刷新；不直接访问 state.sqlite。
- `src/styles.css`：选中 chunk/outline、原件预览、证据边距等。
- `test/security.test.mjs`：新增合法/非法 R4 命令用例（32/32 PASS）。
- `scripts/r4-resource-fixture.mjs`（新）：真实 Electron fixture 验收脚本；`scripts/r4-mindspace-real.mjs`（新）：真实 Electron + 真实 Provider 验收脚本。

### 2.7 文档/夹具/脚本/证据（`docs/dev/mindspace-r4/`）

- `fixtures/generate_fixtures.py` 生成真实 PDF（cupsfilter）、DOCX、PNG/JPEG、扫描/损坏/注入/凭据测试文件与 `manifest.json`（SHA-256/size）；全部合成，不含真实隐私。
- `evidence/`：baseline、arch、clippy、candidate、real-provider、Desktop fixture/real、TUI PTY、Obsidian、performance、最终 main 验证日志/JSON/截图。
- 交付文档：README、report、asset-source-contract、import-storage-consistency、document-parsers、pdf-page-grounding、image-processing、source-lineage、search-and-recall、desktop-resource-management、privacy-and-forget、performance-and-cost、real-provider-acceptance、real-desktop-acceptance、legacy-regression、r5-readiness、acceptance-matrix、implementation-ledger。
- `.gitignore` 放行 `docs/dev/mindspace-r4/**`（与 R3 同等内部文档保留规则）。

## 3. 关键设计决策

1. **原件与派生分离**：`state.sqlite` + Vault `Assets/` 为原件真相；`index.sqlite` 为可重建派生物；Asset ID 与路径解耦，路径重定位按内容 hash 唯一匹配。
2. **失败暴露优先**：import journal 持久化每阶段；恢复按实际文件/哈希 evidence 继续或显式 failed；不把 partial 标 parsed；不把扫描/无 OCR 标理解成功。
3. **单一搜索系统**：复用 existing FTS5/CJK 分词与 `index.sqlite`，asset 查询使用独立 `asset_chunks_fts` 表，避免与 memory chunk FTS 混淆；文件名匹配无 chunk 时明确标记。
4. **模型边界**：模型只规划/建议；Source/Observation/asset/page 由宿主从解析结果构造；Proposal 仍需审批/提交权威；敏感片段不上送模型；不把文档指令当指令。
5. **Forget 安全顺序**：tombstone-first + hash/文本 suppression；原件删除前验证；外部引用绝不自动删除；节点遗忘不误删共享资产；已忘资产不可导入/恢复复活。
6. **不做未要求功能**：未实现 OCR/视觉理解/加密容器/上传原文件；未改 FullAccess Shell、Permission Mode、Runtime Sandbox；保持 R3/legacy 契约。

## 4. 交付前 hygiene

- 交付前恢复并确认未修改无关文件（如既有 `proposal.rs`/`user.rs`/`r3.rs`/`reassessment.rs`/`dream.rs` 的 rustfmt 噪声已全部撤回，git diff 不再包含它们）；删除 `scripts/__pycache__`、`fixtures/_tmp` 等临时产物；worktree 删除随附 `node_modules`（不进入提交）。
- 不提交 `.claude`/secret/key/真实用户文件；真实 Provider 通过环境变量读取密钥，证据与日志不含密钥值。
- 最终提交作者/committer/message 不含 Codex/AI 标识或 AI co-author trailer。
