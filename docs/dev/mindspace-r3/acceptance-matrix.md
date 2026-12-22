# R3 Acceptance Matrix

状态图例：`PASS / FAIL / PARTIAL / BLOCKED / NOT_TESTED`。所有 PASS 仅指向当前最终候选源码取得的证据；历史失败证据保留但不作为最终结果。基线与最终提交信息见文末。

## 1. 原 R3 功能/验收项矩阵

| ID | 验收项 | 判定 | 证据与说明 |
| --- | --- | --- | --- |
| R3-01 | R2+ 完整继承，不重复 Capture/Dream/Organizer/Proposal/Commit Authority/Index | PASS | 基线 `50c70ab9` 本包含 R0–R2+；R3 仅复用/扩展；`cargo test -p leveler-mindspace` 全套；`./dev arch` |
| R3-02 | 独立分支/Worktree，不修改 main 直到验收通过 | PASS | `mindspace-r3` / `CodeLeveler-mindspace-r3`；main 在集成前保持 `50c70ab9` |
| R3-03 | Typed protocol：列表/详情/证据/Diff/审批/提交/用户编辑/auto-commit/健康/迁移/重评 + 请求 ID | PASS | `protocol-contract.md`；`schema_export` 3/3；Desktop `security.test.mjs` 32/32；Desktop `npm run build` |
| R3-04 | Hash/CAS、权限与输入边界校验 | PASS | hash 必须精确；bridge/security/Rust 三层校验；`r3_space_queries_reject_unknown_and_read_denied_spaces`；stale hash/冲突/重复目标测试 |
| R3-05 | Space 访问隔离/授权（未知或拒绝策略 fail-closed） | PASS | 同上 unknown/denied read policy 测试；每 Space 独立 config/vault/state policy；跨 Space 数据不混入投影 |
| R3-06 | 持久 Attention（defer/conflict，去重、证据、审计、重启恢复、no_op 排除） | PASS | `r3_direct_and_attention` 6/6；App 16/16；Desktop attention E2E（`no_op` 排除、ignore/defer/reopen、重评 resolved、重载持久） |
| R3-07 | 受控重新评估（issue / conflicted proposal，不绕审批/不覆盖人工） | PASS | 重评操作幂等/恢复测试；`r3_conflicted_proposal_can_be_reassessed_into_controlled_new_proposal`；Desktop Attention 重评 resolved；冲突提案重评 Rust 集成 |
| R3-08 | 用户直接 Markdown 笔记创建/编辑/历史/恢复，走 Commit Authority | PASS | `user.rs` + Rust 直写测试 + CLI 6/6 + Desktop fixture/真实 Desktop + TUI |
| R3-09 | 保存冲突不覆盖人工版本，并排比较/恢复 | PASS | Desktop fixture 外部编辑冲突题（`conflict_no_overwrite` + reload server）；Attention 提案提交冲突（`approval_conflict_no_overwrite`）；Rust CAS 冲突测试 |
| R3-10 | `/remember` 在 MindSpace 激活时直写 MindSpace，零 Legacy 双写 | PASS | App 16/16 断言；Desktop fixture `/remember` 后 `memory/` 零文件；真实 Desktop `legacy_memory_files=0`；CLI/TUI 相关测试 |
| R3-11 | Desktop 一级知识空间（总览/Space/目录/笔记/预览/编辑/修订/搜索/图谱/设置） | PASS | `r3-knowledge-fixture`/`r3-mindspace-real`/`r3-attention-desktop` 全通过；`npm run build` + 421 tests |
| R3-12 | Desktop 审批中心证据、可信等级、目标 Diff、批准/提交/状态 | PASS | 真实 Provider Desktop 两份提案审批提交；Attention script 审批冲突；Graph/笔记截图与 JSON 证据 |
| R3-13 | Conflicted/Approved/Applied/Unknown 等状态真值 | PASS | 状态机 Rust 测试；Applied conflict 误报修复与回归测试；TUI 超时 unknown 单测；Desktop 动作未知提示/不重放实现；真实 Desktop Applied 后 Vault 字节验证 |
| R3-14 | 低风险 `low_auto` Inbox 自动提交：默认关闭、显式开启、严格资格、审计历史 | PASS | `r3_low_risk_auto_commit_is_opt_in_and_applies_only_eligible_inbox_creates`；CLI auto-commit 测试；Desktop 设置确认开关/默认关闭；真实 Desktop 默认关闭显示 |
| R3-15 | 真实图谱（Node/Relation/Wikilink 区分，过滤、邻接、截断、删除排除） | PASS | `resolved_wikilink_pairs`；fixture 真实 Wikilink 边/过滤/选节点；真实 Desktop 4 节点图；Obsidian Wikilink + reconcile/nodes |
| R3-16 | 布局设置、健康体检、布局迁移预检与应用（计划哈希门禁） | PASS | Desktop fixture（health_plan + layout_apply true）；真实 Desktop 设置页；CLI migrate-layout 测试；Rust 健康/索引测试 |
| R3-17 | 请求超时/未知/重复请求/重连恢复 | PASS（说明） | Desktop runtime SIGKILL + bridge SIGKILL 重连后重新查询成功（fixture E2E）；TUI action timeout unknown 单测；Rust idempotent/并发/崩溃恢复测试；Desktop 30s 慢后端超时未单独注入 E2E（见风险） |
| R3-18 | 非阻塞提醒与模态边界（不打断 turn/goal） | PASS（代码+检查） | Desktop `maybeRemind` 仅在非 busy、知识页未打开、待处理>0 时信息 toast，每日一次 localStorage 日期键，无模态确认；未发现阻塞路径；未单独注入计时 E2E |
| R3-19 | TUI `/memory` MindSpace 模式：列表/预览/提案审核/状态/退出恢复 | PASS | `tui_pty_acceptance.py` 17 项全 PASS（真实 PTY 登录、turn、Capture/Dream 提案、预览、批准、提交、Applied 无冲突、笔记预览、Esc 恢复）；TUI 1979 单测 |
| R3-20 | CLI notes/issues/auto-commit 与既有命令兼容 | PASS | `cargo test -p leveler-cli --test mindspace_commands` 6/6；`--help` 列表 |
| R3-21 | Legacy Memory / Coding Agent 回归 | PASS | `precommit-validation.log`：legacy memory tests、mindspace disabled/switch/fail_closed/language/scheduler/watcher、RFC schema/CLI、Desktop 421 tests、TUI 1979、arch |
| R3-22 | 真实 Desktop（隔离环境 + 真实 DeepSeek Provider，中文/英文） | PASS | `evidence/desktop-real/r3-real-evidence.json` + `desktop-real-run-final.log`：手工笔记、两语言提案、证据/Diff、批准/提交、Vault 文件、搜索/图谱、双语 recall、零 Legacy、重载 |
| R3-23 | 真实 Obsidian GUI / 文件监控 / frontmatter / Wikilink / 移动 | PASS | `evidence/obsidian/obsidian-evidence.json` + `obsidian-run.log`；隔离 HOME/user-data-dir；详见 `obsidian-gui-validation.md` |
| R3-24 | 真实 Provider R2 既有闭环回归 | PASS | `evidence/real-provider-r2-legacy.log` 1 passed |
| R3-25 | Clippy/编译/格式/架构门禁 | PASS | `precommit-validation.log`：CLIPPY_EXIT 0、CHECK_EXIT 0、ARCH_EXIT 0（`arch: PASS packages: 50 rules: 64`）；fmt 对 R3 文件遵循 `rustfmt.toml` |
| R3-26 | FullAccess Shell 保持既有行为；不做 Vault Shell 隔离 | PASS（按任务定义） | 未改 shell 解析/路径隔离；作为非阻塞残余风险披露；`legacy-regression.md` |
| R3-27 | Windows/Linux 真机 | NOT_TESTED | 本轮所有真实 GUI/PTY 验收仅在 macOS；不宣称其他平台实机通过 |
| R3-28 | 长期 soak / 多日调度 | NOT_TESTED | 非本 R3 验收范围；R2 已有重启/调度确定性测试覆盖 |

## 2. 最终 Gate（必须独立判定）

| Gate | 判定 | 证据 / 说明 |
| --- | --- | --- |
| `OVERALL_R3` | PASS | 所有 R3 关键 Gate 通过；未测平台/长期 soak 等非阻塞风险已披露 |
| `REAL_DESKTOP_ACCEPTANCE` | PASS | 真实 Electron + 真实 DeepSeek Provider 全流程；`r3-real-evidence.json` `passed: true` |
| `REAL_TUI_PTY_ACCEPTANCE` | PASS | `evidence/tui-pty-final.log` 17 checks PASS（真实 PTY） |
| `OBSIDIAN_GUI` | PASS | 隔离真实 Obsidian + MindSpace Vault 互操作/文件监控；`obsidian-evidence.json` |
| `REAL_PROVIDER_ACCEPTANCE` | PASS | Desktop 真实闭环 + R2 真实 App 闭环 |
| `APPROVAL_COMMIT_SAFETY` | PASS | Rust 全套（idempotent/并发/冲突/恢复/权限）；Desktop 真实批准提交 + 冲突不覆盖；修复 Applied 冲突误报 |
| `DIRECT_NOTE_EDITING` | PASS | Rust/CLI/Desktop/TUI/真实 Provider + Obsidian 互操作 |
| `DIRECT_REMEMBER` | PASS | App/Desktop/真实 Provider 断言零 Legacy；`/remember` 进 MindSpace |
| `ATTENTION_PERSISTENCE` | PASS | Rust 6/6 + App 16/16 + Desktop Attention E2E 重载/重评 |
| `LOW_RISK_AUTO_COMMIT` | PASS | Rust opt-in 全流程 + CLI + Desktop 设置开关/默认关闭/历史 |
| `CLIENT_RECONNECT_RECOVERY` | PASS | Desktop runtime/bridge SIGKILL 恢复 E2E；TUI 超时 unknown 单测；Rust 幂等/恢复；说明：30s 慢动作未单独注入 |
| `LEGACY_MEMORY_REGRESSION` | PASS | precommit log 全部回归套件通过；FullAccess Shell 未改 |
| `ARCHITECTURE_GATE` | PASS | `./dev arch` PASS（50 packages / 64 rules / 0 ratchet） |
| `R4_READINESS` | PASS | READY_NOT_STARTED：R3 接口/证据/前置条件就绪；R4 未开始/未实现；见 `r4-readiness.md` |
| `LOCAL_MAIN_INTEGRATION` | PASS | `50c70ab9`→`c3d37831` fast-forward（tree `7df4e485`）；main 随后 docs/evidence 提交 `c54c5be7`（tree `3d058f48`）；未 push |
| `FINAL_MAIN_VALIDATION` | PASS | `evidence/final-main-validation.log`（干净 main 冷构建、MindSpace 全套、App 16/16、Legacy memory、Schema、CLI、TUI 1979、Clippy、arch）；`evidence/final-main-provenance.txt`（二进制 `36b671...` / `1.0.30 (c54c5be7ba1c)`）；`evidence/final-main-tui-pty.log` 与 `evidence/final-main-desktop-fixture-evidence.json` 真实产品冒烟通过 |
| `R3_CLEANUP` | PASS | `git worktree remove --force /Users/mengmian/Develop/app/CodeLeveler-mindspace-r3` 成功；branch `mindspace-r3` 保留；其他 worktree 未触碰；main 跟踪树 clean（本 docs-only 提交后） |

## 3. 提交/树记录

- 最终候选（分支已提交）：代码与验收文档提交 `c3d37831205dbf37dc30d7257de50319e069cba2`；Tree `7df4e4856e57df6a9b032b951fa6669001e892e2`。
- 本地 `main` 集成提交：`c54c5be7ba1c55e4c53bab99390d6f904eb9fd54`；Tree `3d058f4831b92775b5467ac0fba117471461eebf`。
- 最终 `main` 构建二进制 SHA-256：`36b671425e943dcc37b48ed483777900b1ff1ebd4e6a8d7eb2b2a6a2abf74d52`。
- 集成方式/清理：本地 `main` 在 `50c70ab9` 上 `git merge --ff-only mindspace-r3` → `c3d37831`（无 merge commit，未 push）；随后 main 上 docs/evidence 提交 `c54c5be7` 及本报告 docs-only 更新，不改变编译源码；已移除临时 worktree `/Users/mengmian/Develop/app/CodeLeveler-mindspace-r3`；保留 branch `mindspace-r3` 与其他任务 worktree；worktree 内构建/临时产物随目录清理，main 构建产物保留；未替换 `/opt/homebrew/bin/leveler`。
