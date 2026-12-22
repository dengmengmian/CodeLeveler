# R2 Acceptance Matrix

基线：`8380b4f2fb5c2c3c5854001d851e9b7c94539b93`（R1 已合入 main）；R2 实现分支 `mindspace-r2`；最终分支源码提交见 [report.md](report.md)。所有日志来自临时 HOME/Vault/state，未触碰真实用户数据。

## 1. R0 设计矩阵 R2-01..R2-15

| ID | 结果 | 证据 / 说明 |
| --- | --- | --- |
| R2-01 Turn settled → Capture Observation/Source | PASS | `mindspace_integration::capture_dream_proposal_commit_and_cross_session_recall_closed_loop`：真实 Application+Mock Provider；Source `claimed`、locator 含 job/session/range/ordinal；Observation `pending→proposed`；无 Vault 直接写 |
| R2-02 Capture worker 崩溃/lease/取消/重启 | PASS | `restart_recovery_imports_committed_capture_and_dreams_durable_inbox`（commit→import 崩溃恢复）；`leveler-memory` CaptureStore claim/lease/retry/恢复既有测试全部通过；取消路径复用 `release_cancelled`/`fail_retryable` |
| R2-03 Dream→Proposal（证据/base/风险） | PASS | 闭环测试、Dream 单测、真实 Provider App/Product 测试；low_auto 仅 `00-收件箱/` create；其他 `requires_approval` |
| R2-04 伪造证据/越界路径/未知字段/超大输出 | PASS | `normalize_plan_rejects_fabricated_evidence_and_out_of_bounds_paths`；`model_plan_rejects_model_supplied_risk_and_unknown_fields`；输出 16 proposals 上限/`DREAM_MAX_OUTPUT_TOKENS` clamp/截断检查；失败无 Proposal/无 Vault 写 |
| R2-05 Approved → Commit Authority → Revision/Index | PASS | `approved_update_proposal_conflicts_with_human_edit_without_overwriting`；R1 `proposal_commit` 9 项；commit 后 index 缺失自动重建；CLI 真实二进制提交测试 |
| R2-06 审批/提交并发 | PASS | R1 `concurrent_approvals_fence_a_single_decision`；R2 修复 `exchange` 同 base 8 线程 0 winner 竞态，20/20 连续通过（`evidence/final-exchange-stress.log`）；跨进程提交仍由 MindSpace scope lease 串行 |
| R2-07 commit intent/exchange/state 崩溃 | PASS | R1 `proposal::crash_recovery_tests` 3 项（abort/roll-forward/conflict 不覆盖用户字节）；R2 未改变 Commit Authority 协议 |
| R2-08 拒绝后 suppression | PASS | R1 `rejected_proposal_suppresses_same_evidence_until_new_evidence_or_override`；R2 `rejected_suppression_applies_before_a_later_plan_can_recreate_it`（重新生成 node id 仍被抑制） |
| R2-09 Task/Goal settle / idle / daily / weekly | PASS（带说明） | turn settle 钩子覆盖 Chat/Resume/Goal continuation（共用 `memory_after_turn`）；`mindspace_scheduler` 验证 idle（阈值 99 下空闲 ~1s 触发）与 daily/weekly 持久 meta/idempotent。未单独脚本化真实 Goal 多窗口调度场景，见剩余风险 |
| R2-10 跨多个调度周期重启补偿 | PASS（带说明） | `restart_recovery_*` 两项验证启动恢复 Capture import 与持久 external plan（无模型重调）；daily/weekly 标记持久在 state.meta。未做跨数日真实时间长跑 |
| R2-11 legacy + MindSpace 同时配置只路由一个 | PASS | `mindspace_switch` 三 turn 热切换：legacy→mindspace→legacy，无双写/回填；`mindspace_integration` 断言无 legacy 目录/prompt 注入；`mindspace_disabled` 默认 legacy 不变；`mindspace_fail_closed` 未初始化 disabled 不 fallback |
| R2-12 模型/file tool 直接写受管 Vault | PASS（残余 shell 说明） | `file_tools_cannot_directly_write_managed_vault_even_in_full_access`：FullAccess 下 `write` 工具被 `MindSpaceVaultPolicy` 拒绝且无文件/Node；state/legacy memory 路径也拒绝。FullAccess shell 仍可被 OS 允许写路径，残余风险见 `security-and-forget.md`（未声称 shell 路径隔离） |
| R2-13 用户直接笔记/`/remember` 等价 | NOT_IMPLEMENTED（R3/后续） | R2 未提供 MindSpace 直写笔记 CLI/协议；Obsidian/外部文件编辑由 R1 reconcile 支持；旧 `/remember` 仍走 legacy 后端，不在 MindSpace 启用时路由。R3 typed command 规划见 `r3-interface-readiness.md` |
| R2-14 Provider 失败/超时/取消 | PASS | `dream_provider_failure_keeps_observation_retryable_and_creates_no_fake_proposal`（503 无假 Proposal、Observation/inbox 保留）；Capture extraction 失败复用 legacy retry 逻辑；取消走 cancel token + lease release；真实超时未单独注入 |
| R2-15 真实 Coding Agent legacy 回归 | PASS | 见 `legacy-regression.md` 与 `evidence/final-*.log`；默认 disabled 不创建 MindSpace、不改变 prompt/tool |

## 2. 最终 Gate

| Gate | 结果 | 证据摘要 |
| --- | --- | --- |
| R1_INHERITANCE | PASS | `cargo test -p leveler-mindspace` 73/73；R1 文档与接口沿用，无复制状态机 |
| R2_BRANCH_ISOLATION | PASS | worktree `/Users/mengmian/Develop/app/CodeLeveler-mindspace-r2` 分支 `mindspace-r2`；基线 main 未被修改直到快速合入；无 push/tag/release/替换安装 |
| CAPTURE_INTEGRATION | PASS | CaptureScope/MKP/import/recovery 测试；`capture-integration.md` |
| DREAM_PROPOSAL_INTEGRATION | PASS | 结构化强制工具、宿主 normalize、external plan、审批/提交、CLI 测试；`dream-proposal-integration.md` |
| OBSERVATION_SOURCE_VALIDITY | PASS | `observation::tests` 解析/ID 稳定性/错误空间/畸形拒绝；集成状态断言 |
| KNOWLEDGE_BACKEND_ROUTING | PASS | disabled/default、fail-closed、switch 三测试与集成隔离断言 |
| APPROVAL_COMMIT_SAFETY | PASS | 高风险审批、人工编辑冲突、拒绝抑制、并发锁修复、CLI hash 校验 |
| CROSS_SESSION_RECALL | PASS | Mock 集成 brief 注入、真实 Provider 新 Session 口令、真实 Product daemon 新 Session 口令；归档排除、Prompt Injection framing |
| SCHEDULING_RECOVERY | PASS（说明见矩阵 R2-09/10） | idle/daily/weekly、重启 import/external plan 恢复、provider 失败保留 |
| FORGET_SAFETY | PASS | R1 forget_safety 6/6；R2 forgotten 内容 import/proposal 抑制测试 |
| PRIVACY_AND_SECURITY | PASS（残余见文档） | secret canary 不入 state/archive；Vault/state 文件工具保护；untrusted data framing；FullAccess shell 残余披露 |
| REAL_PROVIDER_ACCEPTANCE | PASS | DeepSeek 真实 App 闭环测试通过（`evidence/final-real-provider.log`） |
| REAL_PRODUCT_ACCEPTANCE | PASS | 真实 `leveler` 二进制 daemon + CLI 提案审批/提交 + 新 Session recall 通过（`evidence/final-real-product.log`；重试说明见文档） |
| LEGACY_MEMORY_REGRESSION | PASS | legacy app/integration/TUI/CLI/desktop/arch/clippy 全通过（`evidence/final-*.log`） |
| ARCHITECTURE_GATE | PASS | `./dev arch` 50 packages/64 rules/0 ratchet；runtime/coding domain no-mindspace 保持 |
| R3_READINESS | READY_FOR_UI_INTEGRATION | 接口/CLI/投影可用；typed protocol/UI 尚未实现，不宣称 R3 验收 |
| OVERALL_R2 | PASS（R1–R15 中 R2-13 为 R3 范围内未实现；所有 R2 必测 Gate 通过） | 汇总见 report.md |
| LOCAL_MAIN_INTEGRATION | PASS | `main --ff-only` 8380b4f2 → 5b148f2042f64cad59a588d21ce1b677ad9b173c（tree 53d15f5a…）；无 merge commit；未 push |
| FINAL_MAIN_VALIDATION | PASS | main 干净树重跑全部确定性套件、arch、clippy、真实 Provider/Product；`evidence/final-main-*.log`、provenance version 1.0.30 (5b148f2042f6) |
| R2_CLEANUP | PASS | 移除临时 worktree；保留 `mindspace-r2` 分支；删除该 worktree 构建 target；无未归属源码改动；未 push/tag/release/替换安装 |
