# Baseline Audit (Phase 0)

## 结论

R5 继承的核心知识引擎（状态、Vault、索引、Capture/Dream/Organizer、Proposal/Commit Authority、Asset/Visual、Backup/Restore、Cutover、Usage Ledger）完整存在于本地 main `a4358a53`；R5 主要缺口集中在 **Desktop 产品闭环**、**真实 Obsidian GUI**、**Organizer 成本重测与优化**、**全生命周期成本 A/B**、**Release 规模性能** 与 **长时稳定性**。本轮逐项处理，未完成的如实标注。

## 功能清单与基线状态

| 能力面 | 代码位置 | 基线状态 | 本轮结果 |
| --- | --- | --- | --- |
| MindSpace 数据模型/状态/布局/判重/健康 | `capabilities/leveler-mindspace` | R0–R5 已实现；126 tests PASS（R5） | 继承；新增 R51 测试与回归见 `full-regression-report.md` |
| Capture → Observation → Dream → Organizer | `leveler-app/src/mindspace`, `organizer.rs`, `dream.rs` | 已实现；124 样本历史 A/B 96.0%，R5 未复测 | 本轮基线/优化各 3 轮真实 A/B，见 `organizer-*.md` |
| Proposal 审批 / Commit Authority / CAS / 冲突 | `projection/r3/proposal` | 已实现 | 继承；R5.1 Desktop 真机审批/提交 PASS |
| Search / Graph / Watcher / Reconcile | `service.rs`, `index.rs`, `watcher.rs`, `reconcile.rs` | 1k/5k/10k debug 基线存在；release 未测 | 本轮 Release 1k/5k/10k/20k 重测，见 `release-scale-benchmark.md` |
| Backup / Verify / Restore / Displaced 保护 | `capability backup.rs`, CLI `mindspace backup` | 已实现但无 Desktop 入口 | 新增 Runtime typed commands + Desktop UI；真机 UI 创建/校验/恢复 PASS |
| Cutover / Rollback | 原 `leveler-cli/src/mindspace_cutover.rs` | 仅 CLI；Desktop 无法启用/回滚 | 逻辑下沉至 `leveler-app/mindspace/cutover.rs`；Runtime command + Desktop UI；真机启用→回滚→再启用 PASS |
| Provider Usage Ledger | `leveler-runtime-storage::model_requests`, CLI `usage` | 只有 CLI；无时间过滤/分组；Desktop 无入口 | 新增 `summarize_usage`（since/until、lane/provider/model）；Runtime command + Desktop Token 成本页 |
| Desktop 知识空间 UI | `desktop/src/knowledge.mjs` | R3/R4/R4.1 已有 7 tab；本机缺 node_modules 导致 R5 BLOCKED | 恢复依赖；新增 `Token 与成本`、`备份与切换` 两 tab；修复 legacy/disabled 下页面不可达、状态轮询循环、cutover 状态字段 |
| Desktop 视觉/OCR 人工修正 | R4.1 UI + `visual.rs` | 真实 Provider 验收脚本存在，R5 未跑 | 最终候选复跑 R4.1 PASS（见 desktop 证据） |
| Obsidian 兼容层 | `obsidian_compat.rs`, `layout_compatibility.rs` | 只有单元/兼容测试，无 GUI | 新增真实 Obsidian 双向校验脚本，12 组检查 PASS |
| Legacy Memory ↔ MindSpace 路由隔离 | `memory`, `mindspace::route` | 既有独占路由与测试 | 继承；real UI cutover/rollback 与 vault 数据保留已验 |
| TUI `/memory` 与 MindSpace 投影 | `leveler-tui` | R4.1 PTY 15/15 | 事件枚举扩展为 no-op；最终候选 PTY 复跑 |
| CLI `mindspace` 子命令 | `leveler-cli/src/mindspace_cmd.rs` | 完整诊断/备份/切换/usage | 切到 app cutover 模块；CLI 回归见 `full-regression-report.md` |
| 安全边界（Space 权限、Forget、路径、注入、Secret） | mindspace access/forget/secret/quality gates | R5 安全测试通过 | 继承并回归；见 `security-and-permission-regression.md` |
| 长时 24h / 多日 Dogfood | 无 | R5 PARTIAL；无连续运行证据 | 本轮启动可恢复 Soak 并记录；3 自然日无法在单次会话完成 → `PARTIAL/BLOCKED`（见 `long-running-stability.md`） |
| Windows / Linux / 云同步 | — | 明确范围外 | 保持范围外；不影响 macOS 本地 V1 判定 |

## 基线审计发现的真实缺陷（本轮修复）

1. **Legacy/disabled 下 Desktop 知识空间不可达**：`renderContent` 在 `status.error && !initialized` 时直接 `renderUnavailable` 返回，旧版 tabs 不渲染，用户在 Legacy Memory 模式下无法通过 Desktop 查看备份/用量或启用 MindSpace，违反“无需 CLI 切换后端”。修复：非 MindSpace 激活时仍提供 `备份与切换` 与 `Token 与成本` tab，并自动落到维护 tab；旧不可用页面的误导文案删除。
2. **MindSpace 状态轮询自激循环**：`mind_space_loaded` 在总览 tab 再次调用 `refreshTab()` → `refreshStatus()`，每次状态回答又触发下一次查询，导致 DOM 持续重建、真实 Electron 点击不稳定。基线 R3 脚本因时序碰巧通过；本轮修复为总览/用量/维护不因状态事件反向触发自身查询。
3. **Cutover 卡片字段错误**：使用 `status.mindspace_enabled`（不存在）导致开关恒显示关闭；目录/Space 在 Legacy 模式下取投影空字段显示 `-`。改为使用 `cutover_view.status` 的权威配置状态（`backend`/`mindspace_enabled`/`legacy_memory_dir`/`vault_path`/`state_path`/`space_id`）。
4. **Cutover 方向 wire 值与 serde 不一致**：Rust `UiMindSpaceCutoverDirection` 按 snake_case 序列化为 `to_mind_space`，前端曾发送 `to_mindspace` 导致 `unknown variant`。以 Rust Schema 为唯一真相源修正客户端与校验器，并要求 direction 必填（不默认静默改变语义）。
5. **DOM 构造错误 `[object HTMLSpanElement]`**：新增卡片元信息行曾把 Node 当 text 传入 `el`，改为 `metaRow(...children)` 正确 append。
6. **Desktop ESLint 基线错误**：`knowledge.mjs` 未在 ESLint 浏览器 globals 列表中，基线 `npm run lint` 24 errors。将 `knowledge.mjs` 与 `Node` 加入现有 browser globals 配置后 0 errors。
7. **Cutover 领域逻辑位于 CLI**：R5 的 `mindspace_cutover.rs` 在 `leveler-cli`，Desktop Runtime 无法复用；按架构契约迁移到 `leveler-app/src/mindspace/cutover.rs`，CLI 仅调用共享实现。

## 架构约束核对

- Desktop 新页面全部通过 typed Runtime commands/events；不读 SQLite、不写 Vault、不实现 Backup/Cutover/Organizer 算法、不计算 token 账本聚合。
- Runtime 复用既有 `leveler_mindspace::backup`、cutover 模块、`model_requests` 账本；未建第二套记忆引擎/索引/备份/统计。
- 通用内核 `runtime/` 未引入 Coding/MindSpace 语义；`leveler-client-protocol` 仅新增 wire 类型/命令/事件，`leveler-runtime-storage` 新增只读聚合 SQL；未改变 Coding Agent 执行循环。
- `./dev arch` 在最终回归中复核。
