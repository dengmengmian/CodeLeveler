# 集成 Diff 账本（Final 6）

## 基线与隔离

| 项 | 值 |
| --- | --- |
| 起始本地 main | `3f80046d82b22ceb638805641a9a9c955ab8775d`（Tree `5d3a51beeceae9d9630c6ccc48224c10c4bcc7d5`），工作区 clean |
| 候选 Branch / Worktree | `mindspace-ui-v1-integration` / `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler-mindspace-ui-v1-integration`（从 main 创建） |
| 候选代码提交 1 | `089a99992601ff1a244f3f28b9b1d6d692190947` — `feat(mindspace): localize runtime errors and complete UI V1 acceptance`（Tree `e636e3e0ae06b0353c69a81aa9b2469c648abdbe`） |
| 候选代码提交 2 | `94923d68946c2368cf008b81586c2c7b5d7e9312` — `fix(mindspace): exclude vault files that vanish during backup walk`（Tree `915834ebb095869fe6904be81886477d17b7133c`） |
| 候选源码构建 | `1.0.30 (94923d68946c)`，SHA-256 `fd703390e803904f5baae6a7f5bd52c444448320ad2c90e955537464f4a22427`（clean tree debug build） |

未使用 reset/rebase/force；未触碰 main 工作区；未触碰其他 worktree（`mindspace-r0`）与 `mindspace-ui-v1` 原分支/工作树；未删除/改写 R5 Final 或并行任务提交。

**集成结果**：本地 main 已从 `3f80046d` 安全 fast-forward 到 `c03bb6edb459ccf16da96ae1df672c0f2efbdb84`（Tree `ac9b8a06337a2f41fd1073e69826bd0179464c35`），候选提交 `089a9999`、`94923d68`、`c03bb6ed` 全部进入本地 main；未 push（`origin/main` 仍为 `3f80046d`）。最终 main 首次复验发现审核轮询（列表无变化仍重绘）会重置滚动位置，追加最小修复 `f9ceefd4`（`workspace.mjs` 无变化跳过重绘 + 视觉检查跨轮询验证）进入本地 main；随后从干净提交 `a1f2d6d1`（Tree `f2ac3573c9440f3b2cd6f51940606cb09ce695d1`，含修复与 docs 状态）重新构建复验全部 PASS（`1.0.30 (a1f2d6d1d98a)`；Debug SHA-256 `726a930b…`，Release SHA-256 `5118aaa0…`）。其后仅追加 docs/evidence 收尾提交（非 `docs/dev/` 源码差异为 0）。相对初始 main `3f80046d` 的源码 diff 为 32 文件 +2,881/−161。候选 worktree/分支与 UI V1 worktree/已合入分支在确认 clean 且已合入后清理，见 `cleanup-report.md`。

## 祖先继承核对

| 提交 | 含义 | 是否为候选祖先 |
| --- | --- | --- |
| `a27acb6220ea8eeb0e3dfad5d819df7944324472` | R5 Final Product | 是 |
| `f44af7ad36ea91d408bae332908ef6162a0eac34` | R5 Final leftover cleanup | 是 |
| `b8fed347e0f7beffaa482faad8650b5476757f66` | mindspace-ui-v1 合入 tip（含 `49ebea43`、`ead6fd5e`、`9e8a0dc8`、`e8742168`、`cbb1bbd7` 等） | 是 |
| `3f80046d82b22ceb638805641a9a9c955ab8775d` | main 上并行任务已提交改动（conversation flow 布局/状态，11 文件） | 是（保留） |

## main..候选 代码 Diff（32 文件，+2,862 / −157）

| 归属 | 文件 | 说明 |
| --- | --- | --- |
| 错误本地化（新） | `src/mindspace/errors.mjs`、`src/mindspace/error-view.mjs`、`test/mindspace-errors.test.mjs` | 结构化错误码/可用性/Bridge kind/动作状态/解析状態映射 + 折叠技术信息 + 8 单测 |
| 错误本地化（修改） | `src/mindspace/workspace.mjs`、`reader-view.mjs`、`note-view.mjs`、`graph-view.mjs`、`review-view.mjs`、`home-view.mjs`、`store.mjs`、`src/mindspace-window.mjs`、`src/knowledge.mjs`、`src/main.cjs` | 文案映射接线、资料协议白名单新增 2 模块、resize 断点修复（960 Inspector 不残留覆盖） |
| 样式 | `src/styles.css`（+10/-? 仅新增 `.ms-banner-copy`/`.ms-tech-details*` 10 行） | **保留** 3f80046d 的 conversation flow 样式改动；本任务仅追加技术信息折叠样式 |
| 后端（加性） | `leveler-client-protocol/src/mindspace.rs`、`schemas/runtime_event.schema.json`、`schemas/ui_session_snapshot.schema.json`、`leveler-app/src/mindspace/{asset,projection,visual}.rs`、`leveler-tui/src/mindspace.rs` | 加性字段 `UiMindSpaceAssetDetail.vision_unavailable_code`；测试/默认构造同步；schema +8 行×2 |
| 后端（可靠性/分类） | `capabilities/leveler-mindspace/src/asset.rs`、`src/backup.rs` | 权限拒绝与缺失分类（structured I/O kind）；备份 walk 中 Vault 临时编辑文件消失记 `vanished_during_backup` 而非失败（既有 race 测试复现后最小修复） |
| 测试/工具 | `tests/r4_assets.rs`（+1 权限分类回归）、`tests/r5_scale.rs`（+`R5_SCALE_ROOT` 持久化导出 + `space_id`/state counts）、`scripts/mindspace-{ui-v1,ux-closure}.mjs`（中文文案断言 + 错误本地化检查）、新增 `scripts/mindspace-{attention-complete,graph-10k,final-visual}.mjs`、`desktop/README.md` | 验收与文档 |

## 并行任务 `3f80046d` 保护核对

| 文件（来自 3f80046d） | 本候选相对 main 的 diff 行数 |
| --- | ---: |
| `scripts/conversation-architecture.mjs` | 0 |
| `scripts/r6a-duplicates.mjs` | 0 |
| `scripts/thought-layout.mjs` | 0 |
| `src/presentation.mjs` | 0 |
| `src/renderer.mjs` | 0 |
| `src/state.mjs` | 0 |
| `test/conversationArchitecture.test.mjs` | 0 |
| `test/fixtures/conversation-architecture.cjs` | 0 |
| `test/fixtures/thought-layout.cjs` | 0 |
| `test/presentation.test.mjs` | 0 |
| `src/styles.css` | 28 行（仅本任务新增 10 行样式块 + 上下文；3f80046d 的 conversation flow 样式完整保留，build/lint/unit 回归通过） |

## 集成语义检查

| 检查 | 结果 |
| --- | --- |
| Graphite Token 是否被覆盖 | 否；styles.css 仅追加 `.ms-banner-copy`、`.ms-tech-details*` 10 行，未改颜色 token |
| 原 Chat UI 是否被改变 | 否；`renderer.mjs` / `presentation.mjs` / `state.mjs` diff 0；desktop 447 unit + acceptance 双窗口回归通过 |
| 独立窗口仍存在 | 是；acceptance/closure/attention/graph/visual 全部经真实独立 MindSpace window |
| 是否重复启动 Runtime | 否；每个 Electron 实例单共享 Bridge（acceptance/closure `bridgeProcesses` = 1；attention 重连后新 PID 仍为 1） |
| IPC 是否重复注册 | 否；未新增 IPC channel，仅 `mindspace-deliver` 保留既有校验，preload 未改；新增静态模块仅加入 main.cjs 资源白名单 |
| 菜单快捷键是否冲突 | 否；未改菜单 |
| 新旧知识页重复入口 | 否；main 聊天仅入口打开独立窗口，无重复知识页 |
| R5.1 Maintenance 可用 | 是；closure backup/verify/restore/displaced/cutover/rollback/reapply + visual maintenance 入口检查 + Rust `mindspace_r51_maintenance` PASS |
| 其他任务 WIP 是否被复制进候选 | 否；main 起始工作区 clean，候选只包含本任务提交；3f80046d 为已提交历史且完整保留 |

## 证据

- `evidence/final-integration/electron-suite-summary.log`（候选源码 + 二进制身份 + 5 个真实 Electron 套件结果）
- `evidence/final-integration/validation/`（Desktop/Rust/架构门禁日志）
- 每个文件逐项 diff 可通过 `git diff 3f80046d..94923d68 -- <path>` 复核。