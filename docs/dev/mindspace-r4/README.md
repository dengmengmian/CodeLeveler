# MindSpace R4 · Document & Multimodal Knowledge Management

状态：R4 实施与验收记录（专项分支 `mindspace-r4`，专项 worktree `/Users/mengmian/Develop/app/CodeLeveler-mindspace-r4`，基线本地 `main` = `7183ae83`，完整继承 R0–R3）。本目录为交付文档与真实证据；最终主线集成信息见 [report.md](report.md)。

## 1. 结论先行

- 在既有 MindSpace（MKP V1、Vault、Revision、Proposal/Commit Authority、Forget、CJK FTS5、Capture/Dream/Organizer、Desktop 知识空间、TUI/CLI）之上新增真实资料资产管理链路：
  - 托管原件哈希校验导入（PDF/PNG/JPEG/WebP/TXT/DOCX）、同内容去重、外部引用登记（不复制）、原子发布、Intent 崩溃恢复。
  - 文本层 PDF（含中文真实嵌入字体 + ToUnicode）、DOCX（标题/段落/表格）、TXT（UTF-8/UTF-16 BOM/非法编码显式失败）、图片头识别与元数据；复杂 OCR 与视觉模型理解未实现，明确披露。
  - 单一 `index.sqlite` 内新增 `asset_chunks_fts` 与共享 CJK 分词；文件名与内容检索合并、可用性验证、页码/段落/表格/行号定位；CSR/Recall 将资料片段作为不可信数据注入并有界引用。
  - 基于真实提取片段经既有 Organizer/Dream 生成知识 Proposal，宿主绑定真实 Source/Chunk/Asset 身份（模型不可自造 asset/page/source ID），审批/提交仍走唯一 `KnowledgeCommitAuthority`。
  - Desktop「知识空间 → 资料」完成导入、列表、原件/提取预览、搜索、提案、证据跳转、关联知识、遗忘、重载持久化；CLI `leveler mindspace assets ...` 与 TUI `/memory` 资料 tab 同步接入。
  - Forget：tombstone 先写、内容寻址原件删除校验、索引/派生清理、内容哈希与文本指纹抑制、重复导入拒绝复活；删除 Node/Source/Asset/外部引用边界明确；FullAccess Shell 保持既有行为（用户既有决策）。
- 验收：确定性测试 + 真实 Electron/Desktop + 真实 Provider（DeepSeek via `DEEPSEEK_API_KEY`）+ 真实隔离 Obsidian + 真实 PTY TUI 全部取得真实证据；`./dev arch` PASS；Gate 矩阵见 [acceptance-matrix.md](acceptance-matrix.md)。
- 未 Push、未 Tag、未 Release、未替换 `/opt/homebrew/bin/leveler`。

## 2. 文档索引

| 文档 | 内容 |
| --- | --- |
| [report.md](report.md) | 总结、真实结果、Gate、剩余风险、提交/集成记录 |
| [implementation-ledger.md](implementation-ledger.md) | 文件级实现台账与职责边界 |
| [asset-source-contract.md](asset-source-contract.md) | Asset/Import/Chunk 模型、ID、路径、与 Source/Node 契约 |
| [import-storage-consistency.md](import-storage-consistency.md) | 持久导入状态机、去重、原子发布、崩溃窗口与恢复 |
| [document-parsers.md](document-parsers.md) | PDF/DOCX/TXT/图片解析范围、限制与版本 |
| [pdf-page-grounding.md](pdf-page-grounding.md) | PDF 页码、文本片段、真实中英文 PDF 验证 |
| [image-processing.md](image-processing.md) | 图片格式/尺寸/预览、OCR/视觉边界 |
| [source-lineage.md](source-lineage.md) | 证据模型、页面/段落定位、提案证据链路 |
| [search-and-recall.md](search-and-recall.md) | 单一 FTS 索引、文件名/内容检索、权限过滤、Recall |
| [desktop-resource-management.md](desktop-resource-management.md) | Desktop 资料 UI、IPC 安全、预览/搜索/证据跳转 |
| [privacy-and-forget.md](privacy-and-forget.md) | 隐私、秘密边界、Forget 语义与共享引用保护 |
| [performance-and-cost.md](performance-and-cost.md) | 性能/磁盘/内存基准与 Token 记录 |
| [real-provider-acceptance.md](real-provider-acceptance.md) | 真实 Provider 验收日志与结果 |
| [real-desktop-acceptance.md](real-desktop-acceptance.md) | 真实 Desktop / Obsidian / TUI PTY 验收 |
| [legacy-regression.md](legacy-regression.md) | Legacy Memory、R3 产品与 Coding Agent 回归 |
| [r5-readiness.md](r5-readiness.md) | R5 前置条件、剩余缺口与 NOT_TESTED |
| [acceptance-matrix.md](acceptance-matrix.md) | R4 Final Gate 与子项矩阵 |
| `evidence/` | 原始日志、截图、结构化证据、基准数据与失败记录 |
| `fixtures/` | 生成的合成验收资料与 SHA-256 清单（无真实秘密/私人数据） |

## 3. 快速验证命令（隔离 HOME/Vault）

```bash
cargo test -p leveler-mindspace
cargo test -p leveler-app --test mindspace_assets --test mindspace_integration
cargo test -p leveler-cli --test mindspace_assets_commands --test mindspace_commands
cargo test -p leveler-client-protocol --features schema --test schema_export
cargo test -p leveler-tui --lib
cargo check --workspace --all-targets --locked
./dev arch

cd products/codeleveler/desktop
npm run build
node --test test/*.test.mjs
node scripts/r4-resource-fixture.mjs          # 真实 Electron + fixture Provider
# 需要真实 DEEPSEEK_API_KEY（通过 api_key_env 解析，不读取/打印值）：
node scripts/r4-mindspace-real.mjs

python3 ../../../docs/dev/mindspace-r4/tui_r4_acceptance.py
node ../../../docs/dev/mindspace-r4/obsidian-r4-validation.mjs
python3 ../../../docs/dev/mindspace-r4/performance-bench.py
```

## 4. 已知边界（不在 R4 冒充 PASS）

- OCR 未实现；扫描型/无文本层 PDF 导入保存原件并显式标记 `text_unavailable`（`OCR_SUPPORT = NOT_TESTED`）。
- 视觉模型理解未实现；图片只做真实原件存储、格式/尺寸元数据与 Desktop 原件预览，交付模型配置 `vision = false`（`IMAGE_UNDERSTANDING = NOT_TESTED`），不得把文件名当图像内容。
- WebP 解析器覆盖头/尺寸与原件哈希；真实 Desktop 图片预览实物使用 PNG/JPEG（WebP 真实 GUI 渲染未单独验收）。
- 大型文档有界截断（512 chunks / 4M chars / 64 MiB 原件上限），显式标记 `partial`；未实现跨超大文档增量解析或解析任务取消命令。
- 外部引用提取需显式授权；外部文件被修改/删除后转为 `external_changed`/`external_missing`，搜索/预览不显示为有效原件。
- Windows/Linux 未做真实产品验收（`NOT_TESTED`）；FullAccess Shell 保持既有行为，不新增 Vault Shell 写隔离。
