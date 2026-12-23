# Implementation Ledger

Branch `mindspace-r5-1`, worktree `/Users/mengmian/Develop/app/CodeLeveler-mindspace-r5-1`，基于 main `a4358a53`（R5 最终集成 `403ba26f` 之后）。

## 代码变更清单

| 层/文件 | 变更 | 目的 |
| --- | --- | --- |
| `products/codeleveler/leveler-client-protocol/src/mindspace.rs` | 新增 backup/restore/cutover/usage wire 类型（`UiMindSpaceBackup*`、`UiMindSpaceRestore*`、`UiMindSpaceCutover*`、`UiMindSpaceUsage*`），`UiMindSpaceCutoverDirection` 默认 `ToMindSpace` | 唯一 typed 契约，Desktop/CLI/Runtime 共享 |
| `.../command.rs`, `event.rs`, `lib.rs` | 新增 8 个 ClientCommand（查询/创建/校验备份、恢复预检/应用、切换查询/应用、usage 查询）与 8 个 RuntimeEvent，并加入 `session_id()` 穷举 | 无自由文本控制流 |
| `schemas/client_command.schema.json`, `runtime_event.schema.json` | 由 `UPDATE_SCHEMAS=1` 重新生成 | schema 单一真相源 |
| `runtime/leveler-runtime-storage/src/model_request_repo.rs` | 新增 `summarize_usage(since, until)`：lane + provider/model 分组、时间窗口、cached/reasoning/fresh 语义；单测 `summarize_usage_filters_window_and_groups_provider_and_model` | 账本聚合归存储层；不虚构零成本 |
| `runtime/leveler-runtime-storage/src/lib.rs`, `domains/coding/leveler-storage/src/lib.rs` | 导出新聚合类型 | |
| `products/codeleveler/leveler-app/src/mindspace/cutover.rs` | 由 `leveler-cli/src/mindspace_cutover.rs` 迁移而来；去除未使用的 CLI paths 参数与 CLI crate 依赖；新增单测随模块迁入 | 职责归属领域/host 层；Desktop 可复用 |
| `products/codeleveler/leveler-app/src/mindspace/maintenance.rs` | 新增：配置/lease 解析、备份列表/创建/校验、恢复预检（追加活跃 lease 阻断）+ 恢复（shutdown workers/stop watcher → staging restore → 重建索引 → 恢复 watcher/scheduler）、cutover view/apply（config reload + worker/watcher 处理）、usage 投影（timestamp 校验、总数聚合、cost 仅在 priced 时给值） | 复用 authority，不复制算法 |
| `products/codeleveler/leveler-app/src/interactive.rs` | 新增 8 个命令处理分支；恢复/切换在活跃轮次时拒绝；事件携带 typed 结果/错误 | |
| `products/codeleveler/leveler-app/src/lib.rs` | `pub use mindspace::cutover` | CLI 共用实现 |
| `products/codeleveler/leveler-app/src/mindspace/mod.rs` | 注册 `pub mod cutover; pub(crate) mod maintenance;` | |
| `products/codeleveler/leveler-app/src/mindspace/organizer.rs` | 压缩知识 payload：移除冗余 version/policy/note/system dirs/rents 元数据；保留 observation/source/file/kind/language/关系/现有节点摘要与节点身份；prompt 重写见下 | Organizer 成本优化，不丢可追溯证据 |
| `products/codeleveler/leveler-app/prompts/mindspace/knowledge-organizer-v1.md`, `knowledge-evolution-v1.md` | 压缩 prompt 文本并显式澄清文件名 bare stem、update/conflict 边界、短时明确事实进 inbox 等规则（同一 schema/决策契约 v1） | 降低成本同时修复门禁/质量回归 |
| `products/codeleveler/leveler-app/src/mindspace/organizer_eval.rs` | 新增确定性 `organizer_prompt_cost_composition_measurement`；A/B 指标增加 cached/fresh/reasoning tokens（只记录，不改调用/评分） | 成本归因与可复现证据 |
| `products/codeleveler/leveler-app/src/mindspace/{dream.rs,asset.rs,reassessment.rs}` | 移除已不再使用的 `ClaimedObservationInfo.source_id` 字段（源仍保存在 `Observation.source_id` 与 host 证据链中） | 无死字段；`source_id` 不进入模型 prompt 节省 token，证据仍由 host 按 observation_id 解析 |
| `products/codeleveler/leveler-cli/src/mindspace_cmd.rs`, `main.rs` | 调用 app cutover 模块；删除 CLI 本地 cutover 模块 | |
| `products/codeleveler/leveler-cli/src/desktop_bridge.rs` | 新命令 envelope/字段校验（backup id、时间戳、query id、可选空间） | 最小权限/有界输入 |
| `products/codeleveler/leveler-tui/src/reducer/runtime_apply.rs` | 新 RuntimeEvent 归入既有 MindSpace no-op 分支 | 穷举匹配；TUI 行为不变 |
| `products/codeleveler/desktop/src/knowledge.mjs` | 新增 `Token 与成本`、`备份与切换` 两 tab 及全部渲染/查询/动作/结果状态；非 MindSpace 后端仍可进入维护/用量；修复状态轮询自激；cutover 卡片使用 cutover 权威状态 | Desktop 产品闭环 |
| `products/codeleveler/desktop/src/security.cjs` | 新命令白名单与严格字段（direction 必填、backup_id 正则、timestamp、boolean、未知字段拒绝） | IPC 边界 |
| `products/codeleveler/desktop/src/styles.css` | 维护/用量表格、工具栏、复选框、统计 grid 样式（横向滚动避免溢出） | 响应式 |
| `products/codeleveler/desktop/eslint.config.mjs` | browser globals 加入 `knowledge.mjs` 与 `Node` | 修复基线 lint 失败 |
| `products/codeleveler/desktop/test/security.test.mjs` | 新命令合法/非法形状测试 | |
| `products/codeleveler/desktop/scripts/r51-mindspace-desktop.mjs` | 真实 Desktop R5.1 验收脚本（legacy→启用→任务→召回→备份→恢复→用量→布局/主题→回滚→再启用→reload） | |
| `products/codeleveler/desktop/scripts/r51-obsidian-validation.mjs` | 真实 Obsidian 隔离双向兼容验收脚本 | |
| `products/codeleveler/leveler-app/tests/mindspace_r51_maintenance.rs` | Runtime 级集成测试（usage 过滤/分组、cutover 预检/应用/回滚、backup/verify/preview/restore/displaced/index rebuild/搜索） | |
| `products/codeleveler/leveler-app/tests/mindspace_lifecycle_ab.rs` | 真实 Provider 全生命周期 A/B 可执行测试（ignored，默认不烧 token） | |
| `scripts/r51_runtime_soak.py` | 可恢复 24h Runtime Soak 驱动（Phase 6 暂缓运行，见 `long-running-stability.md`） | |

## 删除/移动

- `products/codeleveler/leveler-cli/src/mindspace_cutover.rs` → 迁移为 `leveler-app/src/mindspace/cutover.rs`（git mv）；CLI `mod mindspace_cutover;` 移除，调用改经 `leveler_app::cutover`。
- 未删除业务代码、未移动其他模块、未升级依赖、未改默认配置。

## 与任务的映射

| 任务缺口 | 对应改动 | 验证 |
| --- | --- | --- |
| Desktop 缺 Backup/Cutover/Usage 图形入口 | 协议 + Runtime 命令 + 维护/用量 UI | 真实 Desktop R5.1 脚本 PASS；Runtime 集成测试 PASS |
| Desktop 真实端到端 BLOCKED | 依赖恢复 + 真实 Electron 脚本 | R3/R4/R41/R51 真实 Provider PASS |
| Obsidian GUI 未验证 | 新隔离真实 Obsidian 脚本 | 12 组检查 PASS |
| Organizer 成本 384,216 vs 139,941 未重测/优化 | 同口径 3 轮基线 + payload/prompt 压缩 + 3 轮候选 + 归因/质量回归 | 见 `organizer-*.md`（总 Token 中位下降 >30%、Fresh Input 下降 >30%） |
| 全生命周期成本 A/B 缺失 | `mindspace_lifecycle_ab` 真实 Provider 3 模式 7 任务 | 见 `lifecycle-token-ab.md`（完整 100/10 矩阵未完成 → PARTIAL） |
| Release 性能未测 | 最终候选 Release 1k/5k/10k/20k 基准 + 分析 | 见 `release-scale-benchmark.md` |
| 24h/多日 Dogfood | 暂缓到最后阶段；按用户要求先完成功能，见 `remaining-gaps.md` | `PARTIAL/DEFERRED` |

## 收尾阶段补充变更（真实 Lifecycle/Desktop/Scale 暴露）

| 文件 | 变更 | 目的 |
| --- | --- | --- |
| `products/codeleveler/leveler-app/src/mindspace/recall.rs` | 新增 `recall_fallback_terms`：全查询 token 均匀抽样（≤24）替代只取前 6 个；`recall_with_fallback` 与 `recall_assets_with_fallback` 共用 | 修复中文自然语言查询前缀（“本项目当前生效的…”）挤占主题词导致跨会话 recall 为空；先红后绿：`mindspace_integration::chinese_natural_language_query_recalls_topic_after_generic_prefix` |
| `products/codeleveler/leveler-app/tests/mindspace_lifecycle_ab.rs` | 独立 HOME/工作区临时根、`lang="zh"`（与真实 Desktop 一致）、工具轨迹/节点快照诊断、模式过滤、Disabled 对照不计失败、`control_unexpected` 记录 | 真实 3 模式×7 任务 A/B；防止模型 `cd ..` 读 Vault/state 绕过 recall；诊断召回问题 |
| `capabilities/leveler-mindspace/tests/r5_scale.rs` | 可选 `R5_SCALE_MAX_SCAN_FILES` 覆盖、报告 `environment.max_scan_files` | 20k 压力基准与默认 10k 保护分层验证；默认运行行为不变 |
| `products/codeleveler/desktop/scripts/r51-mindspace-desktop.mjs` | workspace 放独立 OS 临时根并 `realpath` 规范化；HOME/Vault/state 独立于 workspace | 与 lifecycle 相同防绕过；修复后真实 Desktop 验收通过 |
| `products/codeleveler/desktop/scripts/r51-obsidian-validation.mjs` | 新增脚本（真实 Obsidian 隔离 profile/vault） | 26/26 兼容检查 |
| `scripts/r51_runtime_soak.py` | 新增可恢复 soak 驱动（Phase 6 暂缓未运行） | 备查 |
| `products/codeleveler/leveler-app/tests/mindspace_r51_maintenance.rs` | Cutover 后等待 watcher 初始全量 reconcile 完成再创建备份 | 避免 watcher 初始扫描持有的 commit lease 与立即备份的合法 fail-closed 竞态；模拟用户实际等待 |
| `docs/MEMORY.md`, `docs/MEMORY.zh-CN.md` | 补充 Backup/Restore、Cutover/滚动、Usage/成本与新 UI tab 的公开契约说明 | 文档同步 |
| `products/codeleveler/leveler-app/tests/mindspace_integration.rs` | 新增中文自然语言 recall fallback 回归测试 | 锁定修复 |

## 提交与集成状态

- Branch `mindspace-r5-1`：功能 commit `8a59c3b0`；随后 merge main `258e25c8` 产生 merge commit `fbc2deab`（无冲突，`cargo check --workspace --all-features --offline --locked` PASS；merge 后选定测试 PASS）。
- 本地 main：NOT INTEGRATED；main 工作区有并行会话未提交的 TUI 改动/锁文件及运行中 daemon，未在 main 执行 merge/checkout/stash/commit。未 push/tag/release/替换安装二进制。
- 最终候选产物：branch HEAD `fbc2deab` 构建的 debug/release 二进制；详见 `integration-and-cleanup.md` / `candidate-manifest.json`。
