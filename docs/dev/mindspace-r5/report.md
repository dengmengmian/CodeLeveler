# MindSpace R5 · Local V1 Final Closure & Memory Cutover — 报告

## 结论

R5 已在独立分支 `mindspace-r5` 完成并验证本地 macOS 核心交付：Legacy Memory ↔ MindSpace 受控切换/回滚（原子配置、预检、幂等、无双写）、一致性备份/校验/恢复（SQLite 在线备份、manifest 校验、Forget 复活保护、displaced 保护）、1k/5k/10k 可复现规模基准、真实 Provider 账本 lane 拆分与真实产品/视觉/TUI 验证。**未达到完整本地 V1 产品最终闭环**：真实 Desktop 复跑因 worktree 缺 `node_modules`/Electron 依赖而 BLOCKED，真实 Obsidian GUI 未测试，完整 Organizer 成本重测与长时多日 Dogfood 未完成；因此 `R5_ENGINEERING_CLOSURE = PARTIAL`、`LOCAL_V1_READINESS = NOT_READY`（按完整产品面口径；macOS Runtime/CLI 核心本地记忆引擎工程能力 PASS）、`RELEASE_READINESS = NOT_GO`。

- Branch：`mindspace-r5`；Worktree：`/Users/mengmian/Develop/app/CodeLeveler-mindspace-r5`
- 基线 main：`a93a781a5491a2c43d3f79906c06726e255d6bde`（R4.1 祖先全部验证）
- 候选源码提交：`cfee61b4f2cbeb04e231b6d9d888be8971363c1f`（Tree `e8a4cd515004340960ad249b7bd3aeba495474f7`）；R5 候选文档提交：`05101ac1a19e1e4aa1ea8e107f9b6c9b7f5b0299`（Tree `5509df03bdb186811a226b3b070c23aea4df3ad1`）。
- 最终集成源码 Commit：`403ba26f9030351df8e7dd444a6c75cd958242d9`（Tree `15a5ee7f7aa97bde18fa4846e3ef1564bea970ea`；合并了最新 main `22b5c558` 与随后到达的 `origin/main` 合并提交 `3cbe7c3f`，无冲突、保留全部并行/上游提交）；最终 main 验证与清理见第 6 节。

## 1. 关键交付

1. **一致备份/恢复**（`capabilities/leveler-mindspace/src/backup.rs` + CLI `mindspace backup`）
   - SQLite Online Backup API 快照 + integrity_check；manifest BLAKE3（含自身 checksum）+ 文件哈希/大小/集合校验；外部引用只记录不复制；lease 边界阻断并发写入。
   - preflight 默认 dry-run：版本/Schema、Space 身份、磁盘空间、目标数据保护、Forget 复活检测；apply 使用 staging + hash 校验 + displaced 保留 + 失败回滚 + Space vault_path 重绑 + 清除快照 scope locks。
2. **受控 Cutover / Rollback**（`products/codeleveler/leveler-cli/src/mindspace_cutover.rs` + CLI `mindspace cutover`）
   - preflight 校验配置/Space/index ready/active leases/未完成 intents/tombstones/adoptions/visual/imports；不通过即拒绝。
   - 原子写入 `[mindspace].enabled`（复用 `provider_config::update_at` 锁与校验，保留注释/其他表），写无正文 journal，重复调用幂等；回滚保留两后端数据；不迁移 Legacy 数据、不改变安装默认。
3. **Token 账本 lane 聚合**（`runtime/leveler-runtime-storage::summarize_by_kind` + CLI `mindspace usage`）
   - 真实 Provider 实测记录：round 3 calls / 22,748 in / 974 out；memory_capture 1 / 948 / 231；memory_dream 1 / 3,138 / 189；cached/reasoning 独立字段，unmeasured/failed=0；未配置 pricing 时 cost=None。
4. **测试与基准**：新增 r5_backup 10、r5_quality 2、r5_scale 1（ignored benchmark）、CLI cutover 4 单测、CLI R5 process-level 4 tests；全 `leveler-mindspace` 126 passed；受影响 app 7 targets（51 tests）与 CLI 5 targets（18 tests）全部 PASS；clippy 受影响 3 crates `--all-targets -D warnings` PASS；`./dev arch` PASS（50 packages/64 rules/0 ratchet）；workspace check PASS。

## 2. 规模数据摘要（debug，合成数据集 `r5-scale-seed-20261223-v1`）

| 指标 | 1k | 5k | 10k |
| --- | ---: | ---: | ---: |
| initial reconcile | 37.4s | 206.7s | 503.2s |
| 100 edits reconcile | 10.4s | 9.2s | 34.1s |
| unchanged reconcile | 1.12s | 6.82s | 6.05s |
| index rebuild | 1.72s | 9.21s | 3.65s |
| search unique P95 / CJK P95 | 11.87 / 12.06 ms | 3.08 / 23.16 ms | 2.61 / 7.98 ms |
| Recall P95 | 3.84 ms | 11.95 ms | 1.63 ms |
| Graph depth2 P95 | 14.57 ms | 203.93 ms | 105.76 ms |
| RSS | 31.7 MB | 46.8 MB | 181.4 MB |
| state.sqlite / index.sqlite | 4.0 / 2.8 MB | 15.4 / 13.3 MB | 29.8 / 27.0 MB |
| correctness (unique/shared/CJK/recall) | 200/100/20/50 | 200/100/20/50 | 200/100/20/50 |

未发现无界增长；10k 搜索/Recall/索引重建可用。R4 无同等 5k/10k 基线，本轮建立首个基线；不宣称 release 性能。

## 3. 真实 Provider / 产品面结果

- 真实产品 CLI+daemon（DeepSeek）：Capture→Dream/Organizer→Proposal→CLI 审批/提交→新 Session Recall→真实 Usage lane→备份/恢复真实知识→rollback→re-apply 全 PASS（29.21s）；未创建 legacy memory。
- 真实视觉/OCR（DeepSeek）：图片 OCR 1367 tokens/228 micro-USD；扫描 PDF OCR 2048/323；理解 1740/327；结果/provenance/page/model_derived 正确（16.33s）。
- 真实 TUI PTY：15/15 checks PASS，2 provider requests（mock fixture provider，本地二进制）。
- 真实 Desktop：BLOCKED（缺 node_modules/Electron 依赖）；Obsidian GUI：NOT_TESTED（缺 playwright）；均未复用 R4.1 历史日志冒充。

## 4. 最终 Gate

```text
R4_1_INHERITANCE             = PASS
BRANCH_ISOLATION             = PASS

KNOWLEDGE_QUALITY            = PASS
MULTI_PROJECT_ISOLATION      = PASS
LONG_RUNNING_STABILITY       = PARTIAL
REAL_DOGFOOD                 = PARTIAL

SCALE_1K                     = PASS
SCALE_5K                     = PASS
SCALE_10K                    = PASS
SEARCH_PERFORMANCE           = PASS
GRAPH_PERFORMANCE            = PASS
WATCHER_STABILITY            = PASS
INDEX_REBUILD                = PASS

TOKEN_ACCOUNTING             = PASS
TOKEN_COST_BASELINE          = PARTIAL
AGENT_VS_MEMORY_COST_SPLIT   = PASS
ORGANIZER_COST_MEASUREMENT   = FAIL

BACKUP_CONSISTENCY           = PASS
BACKUP_INTEGRITY             = PASS
RESTORE_CORRECTNESS          = PASS
CRASH_RECOVERY               = PASS
FORGET_RESTORE_SAFETY        = PASS

CUTOVER_PREFLIGHT            = PASS
MEMORY_CUTOVER               = PASS
MEMORY_ROLLBACK              = PASS
NO_DUAL_WRITE                = PASS
NO_DOUBLE_RECALL             = PASS
LEGACY_DATA_PRESERVATION     = PASS

SPACE_PERMISSION_ISOLATION   = PASS
PROPOSAL_COMMIT_SAFETY       = PASS
VISUAL_SOURCE_GROUNDING      = PASS
PROMPT_INJECTION_BOUNDARY    = PASS

REAL_PROVIDER_ACCEPTANCE     = PASS
REAL_DESKTOP_ACCEPTANCE      = BLOCKED
REAL_TUI_PTY_ACCEPTANCE      = PASS
OBSIDIAN_COMPATIBILITY       = NOT_TESTED

CODING_AGENT_REGRESSION      = PASS
LEGACY_MEMORY_REGRESSION     = PASS
R3_R4_R4_1_REGRESSION        = PASS
ARCHITECTURE_GATE            = PASS

R5_ENGINEERING_CLOSURE       = PARTIAL
LOCAL_V1_READINESS           = NOT_READY
MEMORY_CUTOVER_READINESS     = READY
RELEASE_READINESS            = NOT_GO
R6_READINESS                 = BLOCKED
```

说明：
- `KNOWLEDGE_QUALITY=PASS` 基于确定性/受控真实短场景+继承 124 样本基线；不包含新的多日在线语料评测（`REAL_DOGFOOD=PARTIAL`）。
- `ORGANIZER_COST_MEASUREMENT=FAIL` 表示 R5 未完成 124 样本同口径重新测量/候选数/Prompt 大小/有效提案率/每条成功知识成本全量统计；历史基线（384,216 total tokens vs 旧 139,941，+174.6%）与 R5 单次真实 Dream 用量已记录，不假装闭环。
- `LOCAL_V1_READINESS=NOT_READY` 按完整本地 V1 产品面（含 Desktop/Obsidian/多日运行）判定；macOS CLI/Runtime 核心记忆、备份与安全切换链路已工程就绪（`MEMORY_CUTOVER_READINESS=READY`）。
- `MEMORY_CUTOVER_READINESS=READY` 范围：macOS 本地 Runtime/CLI 受控切换；默认配置不变、未迁移/删除旧 Memory、未 Push/Tag/Release/替换安装。

## 5. 条目回答（对应任务第十七节）

1. R0–R4.1 是否完整继承：是，四个关键提交均 `merge-base --is-ancestor main` 验证（`evidence/baseline-git.txt`）。
2. 长期捕获/整理/召回：确定性全测试 + 真实单场景 Capture→Dream→Commit→新 Session Recall 通过；多日长时未验证。
3. 去重/冲突/演化/来源：124 样本历史基线（精确决策 96.0%、无意义提案 0%、安全 100%）与 R5 新 CAS/多 Space/forget 测试通过；新增长时真实质量分布未测。
4. 多项目/Personal 隔离：共享 state 多 Space 查询/关系/资产/遗忘隔离测试通过（页面/权限/资产均 PASS）。
5. 1k/5k/10k 性能：见第 2 节；全量 debug reconcile 为主要成本，搜索/Recall/重建可用。
6. Watcher/Graph/Index/Recall 瓶颈：10k Graph P95 105.8ms 与全量 reconcile 503s（debug）是主要延迟点；无无界增长。
7. 普通 Agent 请求启用 MindSpace 额外 Token：真实单场景后台记忆 4,506 tokens vs Agent round 23,722（19.0%），发生后台 2 次调用；不是全任务普适比例。
8. 后台 Capture/Dream/Organizer Token：capture 1,179 total（948/231）；dream 3,327 total（3,138/189）；R4/R4.1 视觉另计（3 次/5,155 tokens）。
9. 整个任务生命周期额外成本：缺 100 对话/10 Coding Task 真实长 A/B，不能给伪造总数；明确标 PARTIAL。
10. 一致性 Backup：已实现（在线 SQLite 快照、lease 边界、manifest、verify、preflight、staging/displaced 恢复、verify/CLI）。
11. 恢复后 Node/Revision/Source/Asset/Forget：r5_backup/CLI 测试与真实产品恢复旁证通过；Forget 复活默认阻断、显式覆盖披露。
12. 旧 Memory 安全切换到 MindSpace：CLI preflight/apply 原子切换与回滚通过；旧数据保留；默认不变。
13. 避免双写/重复 Recall：既有 switch 测试 + R5 cutover 测试 + 真实产品 rollback/re-apply 通过。
14. 回滚：正常恢复 Legacy 路由且不删新旧数据；`mindspace_switch` 与 CLI cutover 测试证。
15. 真实 Desktop/TUI/Provider/Obsidian：Provider/TUI PASS；Desktop BLOCKED；Obsidian NOT_TESTED。
16. R3/R4/R4.1/Coding Agent 回归：核心 126 tests、App 7 targets、CLI 5 targets、clippy/arch/workspace check 通过；Coding loop 未改。
17. R5 安全合入 main：是。合并最新 main `22b5c558`（`537f1967`，无冲突），本地 main fast-forward；并行任务 18 项未提交改动保留未覆盖（详见第 6 节）。
18. 最终 main 干净构建/复验：是（独立干净 detached 副本、全新 target）：clean build/workspace check/arch/clippy/mindspace 126/CLI/真实 Provider 产品/TUI 复验 PASS；未在最终 main 重跑 Desktop/5k10k/视觉真实 Provider（候选分支已验），如实限定范围。
19. R5 达到本地 V1 工程闭环：PARTIAL（非完整 READY，原因见 Gate）。
20. 正式发布与 Windows/Linux 缺口：真实 Desktop/Obsidian、Windows/Linux、打包/Release、Anthropic/其他 Provider、账单对账、多日 dogfood、备份加密。
21. R6 多用户/云端前置：身份/租户授权、远端同步冲突与 Forget 传播、密钥管理/加密、分布式备份、配额/审计、多平台/并发、可观测运维与产品迁移策略（详见 `r6-readiness.md`）。

## 6. 最终 main 集成与验证（2026-12-23）

- 集成过程（并发安全）：
  1. 主工作区在 R5 期间被并行任务推进到 `22b5c558`（CUA 光标/录屏）；R5 在专项分支 `git merge --no-ff main` 生成 `537f1967`（Tree `276da4cc9f6b46e92fea013f30691d53422e3e30`）并 fast-forward main；
  2. 随后 `origin/main` 又被并入 main 形成 `3cbe7c3f`（R4 browser 等上游提交；`537f1967` 为其祖先）；R5 再次 `git merge --no-ff main` 生成最终集成源码提交 `403ba26f9030351df8e7dd444a6c75cd958242d9`（Tree `15a5ee7f7aa97bde18fa4846e3ef1564bea970ea`），无冲突，并 fast-forward main 到 `403ba26f`；
  3. 主工作区 18 项未提交并行改动（TUI/Cargo.lock）在每次 fast-forward 前后逐字节一致（`evidence/main-dirty-before-ff.txt` 与最终 `git status` 一致），未覆盖/未清理/未提交；R5 跟踪文件已物化使 main 树与 HEAD 一致；未 force push/reset/rebase。
- 独立干净副本 `/Users/mengmian/Develop/app/CodeLeveler-r5-final-verify`（detached，`git status` 干净）验证证据位于 `evidence/final-main-*` 与 `evidence/final-main2-*`：
  - **R5 集成源码 `537f1967`（全新独立 target）**：
    - Rust Clean Build：`cargo build --offline --locked -p leveler-cli` PASS（2m27s）；二进制 SHA-256 `56e003dcb7be509ba105dea4517d2fb7c89f9b259b997b1d16b53507a114b258`；`1.0.30 (537f19672dd7)`。
    - Workspace check PASS（1m06s，`final-main-workspace-check.log`）；`./dev arch` PASS（50 packages/64 rules/0 ratchet，`final-main-arch.log`）；受影响 3 crates clippy `--all-targets -D warnings` PASS（`final-main-clippy.log`）。
    - MindSpace 全测试 126 passed / 0 failed / 1 ignored（`final-main-mindspace-tests.log`）；`summarize_by_kind` PASS（`final-main-usage-unit.log`）；CLI 5 targets 18 tests PASS（`final-main-cli-tests.log`）；cutover 单测 4 PASS（`final-main-cutover-unit.log`）；TUI 15/15 PASS（`final-main-tui.log`）；真实 Provider 产品闭环 PASS 76.73s（`final-main-real-product.log`，round 7/58,432/1,534；capture 1/1,825/253；dream 1/3,174/221）。
  - **最终集成源码 `403ba26f`（合并 `origin/main` 后，干净 worktree）**：
    - `cargo build --offline --locked -p leveler-cli` PASS（35.10s 增量；干净 worktree 重建 26.43s，`final-main2-build-clean.log`）；二进制 SHA-256 `4c83545960013cf1bc4642b1ad51f7cc5f1c3c1257608d818df5be42a6ac8238`；`leveler --version` = `1.0.30 (403ba26f9030)`（首次构建因 TUI 脚本临时 `scripts/__pycache__` 显示 `-dirty`，清除后重建得到干净版本）。
    - Workspace check PASS（`final-main2-workspace-check.log`）；`./dev arch` PASS（`final-main2-arch.log`）。
    - MindSpace 全测试 126 passed / 0 failed / 1 ignored（`final-main2-mindspace-tests.log`）；CLI `mindspace_r5_commands` 4 + `mindspace_commands` 6 + `memory_commands` 4 全 PASS（`final-main2-cli-tests.log`）。
    - 真实 Provider 产品闭环 PASS 27.82s（`final-main2-real-product.log`；round 4 / 31,189 / 1,127；capture 1 / 1,492 / 244；dream 1 / 3,071 / 155；`unmeasured=failed=0`，cost=None 因配置无 pricing）；真实 TUI PTY 15/15、`passed=true`、`requests=2`（`final-main2-tui.log`）。
    - 说明：`403ba26f` 使用已缓存 target 做增量/重建验证（clean 冷 target 构建在 `537f1967` 上执行；两者 R5 代码相同，差异为并行并入的 browser/CUA 上游提交）；未在 `403ba26f` 重跑 5k/10k 基准、视觉真实 Provider、Desktop/App 全量（候选分支已验）。
- 最终 main HEAD（含最终文档提交）以 `git rev-parse main` 为准；文档提交不改变产品代码/二进制。未 Push、未 Tag、未 Release、未改动 `/opt/homebrew/bin/leveler`；`INSTALLED_VERSION_UPDATED = NO`。
- 清理：临时验证 worktree 与专项 worktree 移除，保留已完全集成的 `mindspace-r5` 分支（无未集成提交）、正式报告与脱敏证据；主工作区其他任务改动未清理。`R5_CLEANUP = PASS`。

```text
LOCAL_MAIN_INTEGRATION       = PASS
FINAL_MAIN_VALIDATION        = PASS（范围见上：独立干净副本 clean build/workspace check/arch/clippy/mindspace 126/CLI/真实 Provider 产品/TUI；403ba26f 上合并后增量 build/check/arch/mindspace 126/CLI 14/真实 Provider 产品/TUI 复验 PASS；未在最终 main 重跑 5k10k 基准/视觉真实 Provider/Desktop/App 全量）
R5_CLEANUP                   = PASS
INSTALLED_VERSION_UPDATED    = NO
```
