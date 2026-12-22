# R3 Report

状态：`OVERALL_R3 = PASS`（所有 R3 关键 Gate 均已在当前候选上取得真实证据；最终 main 集成的提交/树/二进制哈希见文末占位替换后的记录）。
分支：`mindspace-r3`；Worktree：`/Users/mengmian/Develop/app/CodeLeveler-mindspace-r3`；集成前基线本地 `main` = `50c70ab9`。
最终候选提交/树：`c3d37831205dbf37dc30d7257de50319e069cba2` / `7df4e4856e57df6a9b032b951fa6669001e892e2`。
注意：R4 未开始。

## 1. 真实目标与交付

R3 的目标是把 R0–R2+ 的 MindSpace 知识底座变成可用的个人知识工作空间与交互闭环，而不是重新实现知识引擎：

1. 通过 typed client protocol 把 MindSpace 查询、审批、用户直接编辑、Attention 与健康状态暴露给 TUI/Desktop/CLI，所有写入仍走唯一 Commit Authority。
2. 用户可以直接创建/编辑/恢复 Markdown 笔记并 `/remember`，与模型提案共享同一套 Revision、CAS、冲突保护与索引收敛。
3. Dream/Organizer 的 `defer`/`conflict` 成为持久 Attention 工作，可跨重启恢复、审计与受控重新评估；`no_op` 不制造工作。
4. Desktop 提供一级「知识空间」入口，TUI `/memory` 在 MindSpace 激活时切换为 MindSpace 模式；Legacy Memory 与 Coding Agent 路径保持兼容。
5. 低风险自动提交策略默认关闭，仅在显式开启后自动提交严格符合条件的 Inbox 新建提案。

## 2. 实现要点

- **单一提交权威**：`CreateMindSpaceNote` / `UpdateMindSpaceNote` / `RestoreMindSpaceRevision` 生成 user-origin proposal（自动由用户批准），通过 `service.commit_proposal` 落入 Vault、Node、Revision、Relation 与 Search Index；未复制第二套提交管线。
- **CAS 与冲突**：用户编辑和恢复都要求 `expected_content_hash` + `expected_revision_id`；文件实际哈希变化时返回 `conflicted` 和当前内容，不覆盖人工版本。外部编辑的 stale hash 同样拒绝。
- **Attention 持久化**：新增 `knowledge_issues` 与 `knowledge_issue_events` 表；按 `(space_id, dedup_key)` 去重并合并证据；重评使用持久 `operation_id` 与确定性 proposal operation id，重启后 `recover_interrupted_reassessments` 恢复。
- **低风险自动提交**：每 Space 配置 `setting.auto_commit_low_auto.{space_id}`，默认 false；仅 `LowAuto`、`CreateNode`、`Approved`、organizer 来源、策略判定 `AutoApprove`、无 base revision/hash、canonical Inbox 直接子路径、合法 Markdown 路径可自动应用；每次结果写入审计与 `auto_commit_history`。
- **桌面交互**：新增 `knowledge.mjs` 模块，依赖现有 `renderer` 的 `deliver` 与事件流，不直接打开 SQLite/Vault；安全边界加入 Desktop IPC allowlist/shape 校验与 Rust desktop bridge 校验。
- **TUI**：新增 `mindspace.rs` 状态机/渲染/键处理，`memory.rs` 委托 `/memory` 页面；所有查询带 `query_id`，动作超时标记 unknown 并禁止自动重放。
- **架构保持**：未向 `runtime/` 或 Coding 核心引入 MindSpace/产品语义；`./dev arch` 通过。

## 3. 真实验收中暴露并修复的缺陷

1. **Desktop/事件 wire 命名不一致**：协议变体 `QueryMindSpace` 的 serde 名为 `query_mind_space`，早期 Desktop 客户端使用 `query_mindspace` 导致运行时拒绝；已统一为协议 wire 名并补充 Desktop IPC shape 校验测试。
2. **桌面 IPC 边界遗漏**：初始 `security.cjs` 的 allowed set 与 shape 校验未包含 MindSpace 命令，以及 `space_id`/分页/图谱边界字段遗漏；已补齐精确校验并固化 `security.test.mjs`。
3. **Applied 提案误显示冲突原因**（TUI PTY 真实验收发现）：提案成功应用后，`preview_proposal` 在已应用状态下再次检查 create 目标会把现有节点报告为 `conflict_reason`；`projection.rs` 曾将其显示为冲突，导致 TUI 同时显示 `状态: applied` 与 `冲突: node ... already exists`。已修复：`Applied`/`Rejected` 提案不再投影 apply-time conflict，并在 `r3_low_risk_auto_commit_is_opt_in_and_applies_only_eligible_inbox_creates` 增加回归断言；重新构建后 TUI PTY 再次通过且无该冲突行。
4. **测试脚本问题如实区分**：TUI PTY 最初读取画面早于列表加载（脚本时序问题，非产品加载失败）；随后 fixture 的中文语言门禁拒绝英文文件名（符合现有语言策略，fixture 改为中文文件名后通过）；Obsidian probe 首次超时由更新检查延迟与测试等待策略引起，修正隔离启动和 CLI 参数后才得到通过结果。历史失败记录未删除。

## 4. 验证结果

| 验证 | 结果 | 证据 |
| --- | --- | --- |
| `cargo test -p leveler-mindspace` 全套 | PASS | `evidence/final-rust-validation-2.log` |
| `cargo test -p leveler-app --test mindspace_integration` | PASS 16/16 | 终端日志与 `evidence/final-rust-validation-2.log`（修复测试字段后重跑） |
| `cargo test -p leveler-app --test memory_disabled_integration --test memory_integration` | 见 precommit log | `evidence/precommit-validation.log` |
| `cargo test -p leveler-client-protocol --features schema --test schema_export` | PASS | `evidence/precommit-validation.log` |
| `cargo test -p leveler-cli --test mindspace_commands` | PASS | `evidence/precommit-validation.log` |
| `cargo test -p leveler-tui --lib` | PASS 1979/1979 | `evidence/final-rust-validation.log`；最终修正后另见候选验证日志 |
| Clippy `-D warnings`（受影响 crates all-targets） | PASS | `evidence/precommit-validation.log` |
| `cargo check --workspace --all-targets --locked` | PASS | `evidence/precommit-validation.log` |
| `./dev arch` | PASS | `evidence/precommit-validation.log` |
| Desktop `npm run build` + Node tests | PASS 421/421 | Desktop 输出；`evidence/fixture-desktop/` |
| Desktop 确定性全流程 + runtime/bridge 断线恢复 | PASS | `evidence/fixture-desktop/r3-fixture-evidence.json` |
| Desktop Attention/审批冲突确定性 | PASS | `evidence/attention-desktop/attention-evidence.json` |
| 真实 Provider Desktop | PASS | `evidence/desktop-real/r3-real-evidence.json`、`evidence/desktop-real-run-final.log` |
| 真实 Provider R2 遗留闭环 | PASS | `evidence/real-provider-r2-legacy.log` |
| 真实隔离 Obsidian GUI | PASS | `evidence/obsidian/obsidian-evidence.json`、`evidence/obsidian-run.log` |
| 真实 TUI PTY `/memory` | PASS | `evidence/tui-pty-final.log` |

## 5. 最终 Gate

| Gate | 判定 | 依据 |
| --- | --- | --- |
| `R2_PLUS_INHERITANCE` | PASS | 基线 `50c70ab9` 包含完整 R0/R1/R2/R2+ 源码与测试；R3 未复制状态机 |
| `BRANCH_ISOLATION` | PASS | 全部 R3 改动在 `mindspace-r3` / 独立 worktree，main 未提前修改 |
| `MINDSPACE_TYPED_PROTOCOL` | PASS | 命令/事件/相关 ID/哈希/CAS/protocol 1.25/schema 黄金测试；Desktop IPC 校验测试 |
| `SPACE_ACCESS_ISOLATION` | PASS | `r3_space_queries_reject_unknown_and_read_denied_spaces`：未知 Space fail-closed、撤回 read policy 后拒绝读取且列表为空；每 Space 独立绑定/vault 隔离 |
| `SPACE_NAVIGATION` | PASS | Desktop 总览/Space 选择/目录/笔记/搜索；真实 Obsidian Vault 与 Desktop fixture |
| `DIRECT_NOTE_EDITING` | PASS | 用户创建/编辑/历史/恢复走 commit authority；Desktop/CLI/Rust 测试 |
| `DIRECT_REMEMBER` | PASS | `/remember` 在 MindSpace 模式直写 MindSpace、零 legacy memory 文件；Desktop fixture、App 16/16、TUI/真实 Provider |
| `ATTENTION_PERSISTENCE` | PASS | 持久化 issue/事件、去重、no_op 排除、revision CAS、重评持久续跑；Rust 6/6 + Desktop attention 真实 Electron |
| `PROPOSAL_REVIEW_UI` | PASS | 真实 Desktop 提案详情含证据/可信等级/目标 Diff/审批/提交；真实 Provider 提交两份中英文知识；TUI 提案批准/提交；冲突动作 UI 可操作 |
| `APPROVAL_COMMIT_SAFETY` | PASS | `proposal_commit` 幂等/并发/拒绝抑制/恢复测试；真实人工文件冲突不覆盖（Desktop conflict + 审批冲突 proc）；stale hash 拒绝；Applied 状态不再显示冲突 |
| `LOW_RISK_AUTO_COMMIT` | PASS | 默认关闭；显式开关审计；仅 eligible Inbox create 自动提交；人工/更新/关系永不自动提交；Rust opt-in 测试、CLI、Desktop 设置 toggle |
| `DESKTOP_KNOWLEDGE_SPACE` | PASS | 一级入口与全页交互；确定性 fixture 与真实 Provider 双重验收 |
| `MARKDOWN_REVISION_UI` | PASS | 创建/编辑/预览/历史读取/恢复/并排冲突；真实 Desktop + fixture + Obsidian 互操作 |
| `GRAPH_VISUALIZATION` | PASS | 真实 Node/Relation/Wikilink 图、过滤、邻接选择；fixture 真实 Wikilink 边与过滤、真实 Provider 4 节点图、Obsidian Wikilink reconcile |
| `TUI_MINDSPACE` | PASS | 真实 PTY 加载状态/笔记列表/预览/审批批准/提交/笔记预览/Esc 恢复；TUI 1979 单测通过 |
| `SETTINGS_AND_HEALTH` | PASS | Watcher/索引/错误/健康体检/布局预检与应用/自动策略切换；fixture + 单元测试 |
| `CLIENT_RECONNECT_RECOVERY` | PASS | runtime SIGKILL 自动恢复与 desktop bridge SIGKILL 重连后知识空间重新查询成功；TUI 超时 unknown 测试；Rust 重复审批/提交幂等及崩溃恢复测试 |
| `OBSIDIAN_GUI` | PASS | 真实隔离 Obsidian 打开独立 Vault，编辑器输入保存、frontmatter、Wikilink、移动同步链接、外部编辑检测；MindSpace reconcile/nodes 索引 |
| `REAL_PROVIDER_ACCEPTANCE` | PASS | 中文 + 英文真实验收代号生成/审批/提交/Vault 验证/搜索/图谱/新 session 双语 recall；R2 真实 Provider 闭环回归 |
| `REAL_DESKTOP_ACCEPTANCE` | PASS | 真实 Electron + Bridge + Runtime + 真实 DeepSeek Provider（隔离 HOME/Vault）全流程通过 |
| `LEGACY_MEMORY_REGRESSION` | PASS | `memory_disabled_integration`、`memory_integration`、mindspace disabled/switch/fail_closed/language/scheduler/watcher、TUI/Desktop 既有测试；FullAccess Shell 行为未改 |
| `ARCHITECTURE_GATE` | PASS | `./dev arch` |
| `R4_READINESS` | PASS | READY_NOT_STARTED：R3 接口/证据/前置条件就绪；R4 本身未实现、未开始，详见 `r4-readiness.md` |
| `OVERALL_R3` | PASS | 以上 R3 关键 Gate 全部通过（真实阻塞为 0；未验证项已在各文档与矩阵披露） |
| `LOCAL_MAIN_INTEGRATION` | PASS | `50c70ab9`→`c3d37831` fast-forward（tree `7df4e485`）；main 随后 docs/evidence 提交 `c54c5be7`（tree `3d058f48`）；未 push |
| `FINAL_MAIN_VALIDATION` | PASS | `evidence/final-main-validation.log`（干净 main 冷构建、MindSpace 全套、App 16/16、Legacy memory、Schema、CLI、TUI 1979、Clippy、arch）；`evidence/final-main-provenance.txt`（二进制 `36b671...` / `1.0.30 (c54c5be7ba1c)`）；`evidence/final-main-tui-pty.log` 与 `evidence/final-main-desktop-fixture-evidence.json` 真实产品冒烟通过 |
| `R3_CLEANUP` | PASS | `git worktree remove --force /Users/mengmian/Develop/app/CodeLeveler-mindspace-r3` 成功；branch `mindspace-r3` 保留；其他 worktree 未触碰；main 跟踪树 clean（本 docs-only 提交后） |

## 6. 剩余风险与未验证项（不掩盖）

- **R2 真实 Provider 重跑波动**：最终候选中 `mindspace_real_provider` 首次重跑因 Organizer `dedup_gate` 报告目标路径已存在磁盘而失败，立即重跑通过；两份日志均保留（`evidence/real-provider-r2-legacy-final*.log`），具体磁盘现场因临时目录清理未能定位，已如实披露而非删除失败记录。

- **Windows / Linux**：本轮真实 Desktop、Obsidian GUI、TUI PTY 仅在 macOS 执行；其他平台未做真实运行验收（编译/确定性测试按现有跨平台 CI/代码约束，但本报告不宣称平台实机通过）。
- **FullAccess Shell**：按任务要求保持现有行为，不做 Vault Shell 写隔离。模型/用户通过系统 shell 直接写 Vault 仍属于既有残余风险，由文件工具策略、Commit Authority 与外部 reconcile/冲突检测承担，不作为 R3 阻塞。
- **Obsidian GUI 自动化方式**：真实隔离 Obsidian 进程通过 CDP 连接，创建/移动等操作使用 Obsidian 自身 `app.vault`/`fileManager` API，编辑保存使用真实编辑器键盘输入；未做人工鼠标逐项点选完成全菜单流程。打开/编辑/保存/元数据/链接/文件监控与 MindSpace 互操作均真实观测。
- **Desktop 动作超时**：客户端超时计时/未知横幅路径由实现与 TUI 单测覆盖；Desktop 的 30s 动作超时未单独注入慢后端做 E2E 延迟测试；连接断开/重连与 runtime 重启已真实注入验证。Space 查询与动作均有 `query_id` 关联、单飞与禁止自动重放。
- **真实 Provider 输出波动**：真实模型生成的提案内容/命名依模型当时输出；本候选已验证两次（含最终候选重跑）均成功，但不能保证未来模型输出完全一致；审批/提交/冲突/证据均不依赖模型声明。
- **R4**：多模态/云/更高级自治未实现，不纳入 R3。

## 7. 提交与最终主线记录

- 专项分支候选提交：`c3d37831205dbf37dc30d7257de50319e069cba2`（Tree `7df4e4856e57df6a9b032b951fa6669001e892e2`）
- 代码/协议/测试/报告提交：``a5e1d24468836ecdc196044036ccc703b3d8c6fa`（实现+文档）、`c3d37831205dbf37dc30d7257de50319e069cba2`（候选验证证据）`
- 本地 `main` 最终提交：`c54c5be7ba1c55e4c53bab99390d6f904eb9fd54`（Tree `3d058f4831b92775b5467ac0fba117471461eebf`）
- 最终二进制：`target/debug/leveler` SHA-256 `36b671425e943dcc37b48ed483777900b1ff1ebd4e6a8d7eb2b2a6a2abf74d52`
- 集成方式：`本地 `main` 在 `50c70ab9` 上 `git merge --ff-only mindspace-r3` → `c3d37831`（无 merge commit，未 push）；随后 main 上 docs/evidence 提交 `c54c5be7` 及本报告 docs-only 更新，不改变编译源码`
- 清理：已移除临时 worktree `/Users/mengmian/Develop/app/CodeLeveler-mindspace-r3`；保留 branch `mindspace-r3` 与其他任务 worktree；worktree 内构建/临时产物随目录清理，main 构建产物保留；未替换 `/opt/homebrew/bin/leveler`
- 未 Push / 未 Tag / 未 Release / 未替换 `/opt/homebrew/bin/leveler`。
