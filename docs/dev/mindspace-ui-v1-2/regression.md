# Regression

## 工程门禁（最终 main，干净源码）

| 门禁 | 结果 | 证据 |
| --- | --- | --- |
| `cargo check --workspace --all-targets --locked` | PASS | `evidence/main-validation/logs/cargo-workspace-check.log` |
| `./dev arch`（`xtask arch --json`，隔离 CARGO_HOME offline） | PASS：packages_checked=50, rules_checked=64, ratchet_entries=0, issues=[] | `evidence/main-validation/logs/arch.json` |
| rustfmt 改动 Rust 文件（11 个，`skip_children=true`） | PASS（无 diff） | `evidence/main-validation/logs/rustfmt-check.log` |
| clippy（leveler-mindspace / client-protocol / app / cli，all-targets，`-D warnings`） | PASS | `evidence/main-validation/logs/cargo-clippy.log` |
| Desktop unit | 462 PASS / 0 fail | `evidence/main-validation/logs/desktop-test.log` |
| Desktop build | PASS | `logs/desktop-build.log` |
| Desktop lint | PASS | `logs/desktop-lint.log` |
| Desktop typecheck | PASS | `logs/desktop-typecheck.log` |
| 真实 Electron E2E（UI V1.2） | 63/63 PASS，0 errors | `evidence/main-validation/real-electron/acceptance.json` |
| 精确 10k Graph | 13/13 PASS | `evidence/main-validation/graph10k/graph-10k-evidence.json` |

> 说明：cargo 命令使用隔离 `CARGO_HOME` + 离线缓存，避免共享 `~/.cargo` 锁被其它任务短暂占用；依赖版本由 `--locked` 固定，未改 Cargo.lock 结构。

## Rust / 产品回归（main）

| 范围 | 命令 / 目标 | 结果 |
| --- | --- | --- |
| File Operations / Recovery | `leveler-mindspace --test files_ops` | 3 PASS |
| MindSpace R3 direct / attention | `--test r3_direct_and_attention` | 6 PASS |
| Obsidian 文件级兼容 | `--test obsidian_compat` | 1 PASS |
| R5 Backup / Cutover 后端 | `--test r5_backup` | 16 PASS |
| R4 Assets / Visual | `--test r4_assets --test r41_visual` | r41_visual 5 + r4_assets 18 PASS |
| Vault / Forget 安全 | `--test vault_consistency --test forget_safety` | forget_safety 6 + vault_consistency 12 PASS |
| Protocol Schema drift | `leveler-client-protocol --features schema --test schema_export` | 3 PASS（client_command / runtime_event / ui_session_snapshot） |
| Legacy Memory | `leveler-memory --lib` | 250 PASS |
| Coding Agent | `leveler-coding-engine --lib` | 110 PASS |

## 真实 Electron 产品回归（同一次 63 检查）

| 能力 | Check |
| --- | --- |
| 独立窗口与聊天保留 | `independent_mindspace_window_and_runtime_ready`、`chat_preservation_main_window_still_shows_reply` |
| PDF 真实阅读器 | `pdf_asset_uses_real_pdfjs_viewer`（canvases=1，页码/缩放/对照） |
| OCR | `pdf_ocr_real_consent_and_model_derived_result`（无文本层 scanned.pdf、真实 consent、model_derived 输出） |
| 图片 / TXT / DOCX | `image_asset_opens_in_internal_viewer`、`txt_asset_opens_with_extracted_text`、`docx_asset_opens_extracted_content_view` |
| Review Center | `review_center_renders_and_remains_interactive` |
| Backup / Cutover | `maintenance_backup_cutover_views_render` |
| 响应式/主题 | `responsive_1600_1280_960_light_dark_no_overflow_and_toolbar_visible` |
| Runtime 收尾 | `runtime_reconcile_clean_and_notes_preserved`、`no_renderer_errors` |

## 未运行 / 沿用决定

- 历史已忽略的 24h Soak、3 天 Dogfood、完整 100/10 Token 矩阵：继续 DEFERRED/NOT_RUN（R5 Final 决定，不因本轮 UI 自动恢复）。
- Windows/Linux 真实验收、正式安装包、Release/RC 实验室门禁：未运行，`RELEASE_READINESS = NOT_GO`。
- 完整 V1.1 的 41-check UX closure 独立脚本未以旧 UI 选择器原样重跑；其产品能力（窗口、阅读器、Review、Backup/Cutover、响应式）由本轮 63 检查与既有单测/Rust 回归覆盖；旧脚本与旧证据保留为历史。

## 结论

相关工程门禁全部通过，未发现由本轮引入的未解决回归。
