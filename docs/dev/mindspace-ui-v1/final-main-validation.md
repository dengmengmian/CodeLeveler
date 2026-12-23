# Final 9 · 最终 main 验证报告

## 结论

`FINAL_MAIN_VALIDATION = PASS`（最终 main 干净提交源码，macOS arm64 本地范围）。

最终 main 在用户确认最终视觉方向（`USER_VISUAL_SIGNOFF = PASS`，2026-12-24）后由本地 `3f80046d` 安全 fast-forward 到 `c03bb6ed`。首次干净源码复验（提交 `c03bb6ed`）暴露一处真实问题：审核视图每 5s 轮询，即使列表未变化也重建视图并清除滚动位置（`visual_review_actions_reachable_in_viewport` 失败）。修复提交 `f9ceefd4` 后，纯 docs 状态提交 `a1f2d6d1` 作为干净构建源重新执行全部门禁与 5 套真实 Electron 验收，**全部 PASS，194/194 checks，0 renderer error**。

## 身份

| 项 | 值 |
| --- | --- |
| 验证源码提交 | `a1f2d6d1d98a5ad36c29ba657f9c5f74f45fdfdf` |
| 验证源码 Tree | `f2ac3573c9440f3b2cd6f51940606cb09ce695d1` |
| 验证时工作区 | clean（`git status --porcelain` 0 行） |
| 审核轮询滚动修复 | `f9ceefd4` — `fix(mindspace): keep review scroll position across unchanged polls`（`workspace.mjs` + 视觉检查，2 文件 +21/−6） |
| Debug Runtime Binary（Electron 验收用） | `1.0.30 (a1f2d6d1d98a)`，`353,659,784` bytes，SHA-256 `726a930b404f7fd3b1583a4928490427b7af041f56d51492328b0936f4033126` |
| Release Runtime Binary（干净源码构建） | `1.0.30 (a1f2d6d1d98a)`，`123,643,272` bytes，SHA-256 `5118aaa001d11386726e982e0d9e6c05c06856a8cb41ef6f58cacd1488745fa6`（`cargo build --release --offline --locked -p leveler-cli --bin leveler`，`CARGO_PROFILE_RELEASE_STRIP=false`） |
| Desktop Build Identity | source-run Electron 44.5.1（`desktop/package.json` 0.1.0），`npm run build` / `typecheck` / `lint` PASS |
| Test Environment | macOS Darwin 27.2.0（27.2.1）arm64，rustc 1.90.0，Node v25.2.1，Electron 44.5.1，隔离 HOME/Vault/workspace + 本地测试 SSE Provider |
| `DEEPSEEK_API_KEY` | 未配置（`deepseek_env_present=no`） |
| 集成前 main / 集成目标 | `3f80046d82b22ceb638805641a9a9c955ab8775d` → `c03bb6edb459ccf16da96ae1df672c0f2efbdb84`（fast-forward，未 push） |
| 最终交付 tip | 本报告与最终证据的 docs-only 提交（父提交 `a1f2d6d1`）；非 `docs/dev/` 源码差异为 0 |

## 最终 main 门禁（干净源码 a1f2d6d1）

| 门禁 | 结果 | 证据 |
| --- | --- | --- |
| Debug Rust build (`leveler-cli --bin leveler`) | PASS | `evidence/final-main/validation/debug-build.log`、`binary-identity.txt` |
| Desktop build / typecheck / lint | PASS | `evidence/final-main/validation/desktop-{build,typecheck,lint}.log` |
| Desktop unit | **447 PASS / 0 fail** | `evidence/final-main/validation/desktop-unit.log` |
| Architecture Gate (`./dev arch`) | **PASS**（50 packages / 64 rules / 0 ratchet） | `evidence/final-main/validation/arch-gate.log` |
| Workspace check (`cargo check --workspace --all-targets --locked`) | PASS | `evidence/final-main/validation/workspace-check.log` |
| Clippy (`--workspace --all-targets -- -D warnings`) | PASS 0 warnings | `evidence/final-main/validation/clippy-workspace.log` |
| Rust `leveler-mindspace` 全 targets | **138 PASS / 0 fail / 1 ignored（r5_scale 手工基准）** | `evidence/final-main/validation/rust-mindspace.log` |
| Rust `leveler-client-protocol --all-features` | **177 PASS / 0 fail** | `evidence/final-main/validation/rust-protocol.log` |
| Rust `leveler-app` MindSpace/Memory 8 targets | **60 PASS / 0 fail** | `evidence/final-main/validation/rust-app-mindspace.log` |
| Rust `leveler-tui --lib mindspace` | 10 PASS | `evidence/final-main/validation/rust-tui-mindspace.log` |
| Rust `leveler-memory --lib`（Legacy Memory） | **250 PASS** | `evidence/final-main/validation/rust-memory.log` |
| Rust `leveler-agent --lib`（Coding Agent） | **788 PASS** | `evidence/final-main/validation/rust-agent.log` |
| Release Rust build（`--release --offline --locked`） | PASS（clean，无 `-dirty`） | `evidence/final-main/validation/release-build.log`、`release-binary-identity.txt` |

## 最终 main 真实 Electron 验收（独立 MindSpace 窗口 + Chat 窗口，共享 Bridge）

| 套件 | 检查数 | 结果 | Page Error | 截图 | 证据 |
| --- | ---: | --- | ---: | ---: | --- |
| acceptance（独立窗口生命周期、双窗口并发、编辑/Revision/CAS、真实 PDF/图片/DOCX/TXT、OCR 对照、全局/局部图谱、审核、维护入口、响应式/主题、重启） | 104 | PASS | 0 | 19 | `evidence/real-electron/acceptance.json` + PNG；`evidence/final-main/acceptance.json` + `acceptance.log` |
| closure（Legacy/Disabled/未初始化/空/无权限、外部授权/权限撤销/缺失、OCR 失败/无 Vision、Backup/Verify/Restore/displaced、Cutover/Rollback/Reapply、Forget、Unknown 超时、断线重连、305 节点有界图） | 42 | PASS | 0 | 17 | `evidence/final-electron/closure-evidence.json` + PNG；`evidence/final-main/closure-evidence.json` + `closure.log` |
| attention（Attention 完整 20 checks） | 20 | PASS | 0 | 6 | `evidence/final-integration/attention/`；`evidence/final-main/attention-evidence.json` + `attention.log` |
| graph-10k（精确 10,000 节点，Typed Protocol） | 13 | PASS | 0 | 1 | `evidence/final-integration/graph10k/`；`evidence/final-main/graph-10k-evidence.json` + `graph10k.log` |
| final-visual（4 组 × 浅/深 × 1280/960/1600 + 补充视图，自动布局） | 15 | PASS | 0 | 40 + `gallery.html` | `evidence/final-visual/`；`evidence/final-main/visual-evidence.json` + `visual.log` |
| **合计** | **194** | **全 PASS** | **0** | **83 + gallery** | `evidence/final-main/validation/summary.log` |

每个最终 JSON 的 `binary_version` 为 `1.0.30 (a1f2d6d1d98a)`、`runtime_head` 为 `a1f2d6d1d98a5ad36c29ba657f9c5f74f45fdfdf`。全部截图与 JSON 已由最终 main 运行结果替换到对应证据目录（`real-electron/`、`final-electron/`、`final-integration/attention/`、`final-integration/graph10k/`、`final-visual/`）。

### 最终 main 10k 图谱数据（Final 1）

| 项 | 最终 main 测量 |
| --- | --- |
| 数据集 | 预生成 `R5 scale benchmark`，`scale=10000`，10,000 nodes / 9,998 state relations / 10,501 revisions / 1,221 sources / 10,011 vault files，index ready，index SHA-256 `c1d4b0392b1a249d585220f83684336a10198f41a6c6b16fa329c90c77eb7e61` |
| Typed query `query_mind_space_graph(240,480)` | 3 次：114 / 109.5 / 108.8 ms；`total_nodes 10000`、`nodes 240`、`edges 239`、`truncated true` |
| 首次 UI 渲染 / 最大事件循环滞后 | 237 ms / 48.6 ms |
| 过滤（wikilink / all） | 30 / 30 ms；恢复 all 后 240 节点 / 238 边 |
| 搜索 / 选择 / 跳转 / 局部图谱 / 交互响应 | 9 / 5 / 70 / 46 / 1 ms |
| DOM 有界 | 全局 3 轮 1,999；局部 3 轮 335；总计样本 `[1999,335,1999,335,1999,335]` |
| 内存（进程工作集，进入图谱前 → 后） | Browser 212,016→223,216 KB；GPU 102,480→147,568 KB；Utility 48,320→48,320 KB；Chat Tab 165,184→171,712 KB；MindSpace Tab 170,208→292,624 KB |
| CPU（同上采样） | 图谱渲染瞬间 Browser 0.63%、GPU 0.77%、Chat Tab 0.06%、MindSpace Tab 2.65%；无持续高占用 |
| 正确性/只读 | 240/240 节点路径存在于真实 Vault；边全部为带类型 `relation`（239）；H1/标题匹配验证通过；验收后数据集状态与索引未变；无 renderer error |

### 最终 main 视觉矩阵关键测量（Final 5）

| 项 | 最终 main 测量 |
| --- | --- |
| 1280×800 | workspace 734px、Inspector 256px、编辑区 657×480、PDF stage 667×456、OCR 面板 292px |
| 960×600 | Inspector 隐藏（0px）、workspace 670px、无横向溢出（全部四组） |
| 1600×1000 | Inspector 290px、workspace 994px（四组 in `visual-evidence.json`） |
| 审核操作可达（跨轮询验证） | 滚动主区域 `scrollTop=568`、跨 5s 轮询（等待 5.3s）后仍 `mainScrollTop=568`，批准按钮 top 595 / bottom 623（窗口高 800） |
| 审核信息 | 详情含证据与来源、技术信息默认折叠、刷新按钮 0、批准按钮 1 |
| 图谱控件 | toolbar y 129–210 / stage y 210–721 不重叠；8 节点 9 边；Rail 顺序主窗口 0 → MindSpace 1 → 图谱 2 → 待确认 3 |
| 布局检查 | 15/15 PASS；40 张截图 + 离线 `gallery.html`；0 renderer error |

## 首次复验失败与修复记录（保留证据）

- 首次在 `c03bb6ed` 上执行最终 main 干净源码验证：除 visual 外全部门禁与套件通过；`visual` 退出码 1。
- 失败原始证据保留：`evidence/final-main/validation/history-c03bb6ed-visual-failure/`（`summary.log`、`visual.log`、`visual-evidence.json`、`release-binary-identity.txt`）。
- 失败详情：`visual_review_actions_reachable_in_viewport` 记录 `scrollInfo.main.scrollTop=568`，220ms 后 `actionsGeometry.mainScrollTop=0`、按钮回到 `buttonTop=1163`（视口外）。
- 根因：审核视图 `poll()` 每 5s 调用 `refreshProposals`/`refreshIssues`，即使列表内容完全未变化也在回调中 `bumpView('reviews') + paintAll()`；`paintContent()` 因 view token 变化重新挂载 `renderReviewView`，导致审核滚动位置被重置。
- 修复 `f9ceefd4`：`refreshProposals` / `refreshIssues` 比较返回的列表与总数；首次加载或内容变化才重绘，未变化时跳过 `bumpView + paintAll`；详情操作/批准/拒绝流程仍各自显式刷新并重读详情。视觉检查加强为滚动后跨一个轮询周期（5.3s）再断言 `mainScrollTop > 0` 与批准按钮位于视口内。
- 修复后单独 visual 套件 15/15 PASS（含加强断言），随后在 `a1f2d6d1` 干净源码完整重跑以上全部结果（本次报告数据）。

## 清理结果

`UI_V1_CLEANUP = PASS`；执行日志：`evidence/final-main/validation/cleanup.log`。

| 项 | 结果 |
| --- | --- |
| `CodeLeveler-mindspace-ui-v1-integration` worktree / `mindspace-ui-v1-integration` 分支 | 已确认 clean 且为 main 祖先（`c03bb6ed`）→ worktree 删除、`git branch -d` 删除 |
| `CodeLeveler-mindspace-ui-v1` worktree / `mindspace-ui-v1` 分支 | 已确认 clean 且为 main 祖先（`b8fed347`）→ 删除（历史提交保留在 main） |
| 临时数据 | `/tmp/leveler-ui-v1-10k-fixture`、`/tmp/candidate-validation`、`/tmp/final-main-validation`、`/tmp/visual-fix`、候选/最终校验脚本、`.leveler-attention-*`/`.leveler-final-visual-*`/`.leveler-graph10k-*`/`.leveler-ux-closure-*`/`.leveler-ui-v1-*` profile 已清理 |
| 残留进程 | 0（`desktop-bridge` 与各 Electron 验收脚本无残留） |
| 保留项 | `CodeLeveler-mindspace-r0` worktree（未触碰）；用户真实 Vault / 旧 Memory / 原分支历史；`docs/design/mindspace-ui-v1/` 设计参考；报告/证据目录；上述首次失败证据；其他任务临时目录（如 `/tmp/leveler-*` 通用运行目录，不在本任务范围） |
| Git 状态 | 本地 main；`origin/main` 仍为 `3f80046d`（未 push）；未 tag/release/替换 `/opt/homebrew/bin/leveler`；未进入 R6 |

## 最终 main 之后差异证明

- `a1f2d6d1` 是本次全部干净门禁与 Electron 验收的源码提交；其后唯一追加提交是本报告、更新后的报告/矩阵及最终 main 证据（全部位于 `docs/dev/mindspace-ui-v1/`）。
- 证明命令：`git diff --name-only a1f2d6d1..HEAD -- ':!docs/dev'` 输出为空；`git diff --stat a1f2d6d1..HEAD -- ':!docs/dev'` 为 0 行。相对初始 main `3f80046d` 的源码 diff 为 32 文件 +2,881/−161。

## 未验证 / NOT_TESTED / 发布边界

- 真实外部 Provider（DeepSeek 文本/vision）：`DEEPSEEK_API_KEY` 未配置（`deepseek_env_present=no`），本轮未做真实外部 Provider 冒烟；本地测试 SSE Provider 不等于真实外部 Provider。真实 Provider 证据沿用 R5 Final。
- 真实 Obsidian.app、Windows、Linux：未在本轮实机复跑，`NOT_TESTED`，沿用 R5 Final（Obsidian 26/26 等）。
- R5 Final `RELEASE_READINESS = NOT_GO` 不改变；未 Push / Tag / Release / 替换 `/opt/homebrew/bin/leveler`；未进入 R6。
- 10k Reconcile 既有约 217s（Release）瓶颈未优化，仅验证索引 ready 后的 UI 图谱。