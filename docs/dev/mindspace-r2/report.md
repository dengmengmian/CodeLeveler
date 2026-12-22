# MindSpace R2 · Final Report

## 1. 最终结论

```text
R1_INHERITANCE = PASS
R2_BRANCH_ISOLATION = PASS
CAPTURE_INTEGRATION = PASS
DREAM_PROPOSAL_INTEGRATION = PASS
OBSERVATION_SOURCE_VALIDITY = PASS
KNOWLEDGE_BACKEND_ROUTING = PASS
APPROVAL_COMMIT_SAFETY = PASS
CROSS_SESSION_RECALL = PASS
SCHEDULING_RECOVERY = PASS (Goal 特有调度场景未单独脚本化)
FORGET_SAFETY = PASS
PRIVACY_AND_SECURITY = PASS (FullAccess shell 路径残余见下)
REAL_PROVIDER_ACCEPTANCE = PASS
REAL_PRODUCT_ACCEPTANCE = PASS
LEGACY_MEMORY_REGRESSION = PASS
ARCHITECTURE_GATE = PASS
R3_READINESS = READY_FOR_UI_INTEGRATION
OVERALL_R2 = PASS (R2-13 direct note/remember 留给 R3)
```

R2 在当前 R1 知识底座上完成了真实闭环：Session settle → 共用 CaptureStore（MKP Observation）→ MindSpace Source/Observation → 共用 ConsolidationStore claim/lease → Dream 结构化 Proposal（宿主校验与风险策略）→ R1 Proposal 状态机/KnowledgeCommitAuthority → Vault/Revision/Index → 下一 Session 有界 Recall 注入。默认 `[mindspace].enabled=false` 保持旧 Memory；启用后单后端路由/fail closed/切换不双写；调度含 turn settle、空闲、daily/weekly、重启补偿；安全覆盖 secret 投影、Prompt Injection 数据框定、证据等级、forget 归一化抑制、人工编辑冲突、文件工具 Vault/state 写保护。

- 实现提交：`ad9606e5c33061ee250f1f07d439ab959c10d108`（R2 功能）
- 测试加固提交：`056b0fb7c70e14be65a46f5680d6dc5a031659af`（真实产品测试等待/提示加固）
- 分支文档/证据提交：`5b148f2042f64cad59a588d21ce1b677ad9b173c`（已 fast-forward 合入本地 `main`）
- 基线：`main = 8380b4f2fb5c2c3c5854001d851e9b7c94539b93`（R1 已合入）
- 合入后 `main`（验证提交）：`5b148f2042f64cad59a588d21ce1b677ad9b173c` / tree `53d15f5aa8a15621f7aab189a40472a47136d2e5`
- 本地 `main` 最终 clean build 二进制：`1.0.30 (5b148f2042f6)`，debug binary SHA-256 `7ad65419e71c96a86f2ea56741ddd9db9bd660073c14895a2d752e1961349f69`
- 分支：`mindspace-r2`（保留，未强制删除；临时 worktree 已清理；未 Push/Tag/Release）
- 安装二进制未替换：`/opt/homebrew/bin/leveler` 仍为 `1.0.30 (c78171b74cdb)`

## 2. 改动摘要

| 层 | 变更 | 主要文件 |
| --- | --- | --- |
| 共享能力 | CaptureScopeLayout/ObservationFormat（LegacyV2/MkpV1，legacy projection 开关）；外部计划持久化/恢复/归档；保留 legacy 默认适配器 | `capabilities/leveler-memory/src/{capture_store,consolidation,lib}.rs` |
| MindSpace | deterministic ID；proposal operation 幂等；有界 recall；commit 后缺索引自动重建；forget 归一化文本指纹与 suppression；CAS 并发路径锁修复 | `capabilities/leveler-mindspace/src/{ids,state,proposal,service,forget,exchange}.rs` |
| App 运行时 | `[mindspace]` 配置/路由、Capture/Dream worker、MKP import、重启/空闲/daily/weekly 调度、recall brief、Vault/state 文件工具 policy、当前 prompt query 传递 | `products/codeleveler/leveler-app/src/mindspace/*`、`memory/capture.rs`、`lib.rs`、`session.rs`、`global_config.rs`、`config_manager.rs`、`interactive.rs` |
| CLI | `mindspace observations`、`proposals list/show/approve/reject/defer/resume/commit/history`（hash 校验 + 共用状态机） | `products/codeleveler/leveler-cli/src/{cli,mindspace_cmd}.rs` |
| 架构/文档 | runtime-host/server 传递允许 mindspace；公开 MEMORY 双语说明；本目录设计与验收记录 | `.leveler/architecture-boundaries.json`、`docs/MEMORY*.md`、`docs/dev/mindspace-r2/` |

## 3. 验证结果

分支最终测试日志位于 `evidence/final-*.log`（来自 `mindspace-r2` 提交执行）：

| 套件 | 结果 |
| --- | --- |
| `leveler-mindspace` | 73 passed（41 unit + 6 forget + 1 perf + 9 proposal + 4 search + 12 vault） |
| `leveler-memory` | 250 lib + 1 namespace passed |
| app MindSpace unit (`--lib mindspace`) | 5 passed（Dream/observation） |
| `mindspace_integration` | 10 passed |
| `mindspace_scheduler` | 2 passed |
| `mindspace_disabled` | 1 passed |
| `mindspace_fail_closed` | 1 passed |
| `mindspace_switch` | 1 passed |
| CLI `mindspace_commands` | 4 passed |
| Legacy memory/integration/disabled/app/TUI/CLI/manual_review/desktop | 28+3+24+38+4+2+6 passed |
| Clippy（4 crate all-targets `-D warnings`） | PASS |
| `./dev arch` | PASS 50 packages / 64 rules / 0 ratchet |
| Real provider (`mindspace_real_provider`, DeepSeek) | PASS |
| Real product (`mindspace_real_product`, real binary daemon+CLI, DeepSeek) | PASS（测试同步/真实模型随机性说明见 `real-provider-acceptance.md`） |
| Exchange 并发压力 | 20/20 PASS |

## 4. 剩余风险与边界

1. **R2-13 用户直接笔记/`/remember` 等价**：未在 MindSpace 后端实现（NOT_IMPLEMENTED）；当前需通过 Obsidian/外部文件编辑由 reconcile 采纳，或经 Dream/Proposal。旧 `leveler memory` CLI 仍只操作 legacy memory；R3 统一 UI/typed command 时决策。
2. **FullAccess shell**：文件工具受 `MindSpaceVaultPolicy` 保护，但 FullAccess 的 shell 命令若非沙箱限制可写 Vault 路径；未经 shell 路径解析/沙箱层修改。非 Full 模式由既有权限/sandbox 边界约束。需要强保证时应在执行层增加 Vault 写隔离（跨层变更）。
3. **真实模型随机性**：真实产品验收曾因模型提案未按断言携带口令/等待同步失败；已等待 Dream 归档并强化提示，最终通过，但不将模型文本当确定性完成证据。安全/提交结论来自 Host 状态机与文件字节。
4. **Goal 调度**：Goal continuation 共用 turn settle hook，但未单独脚本化真实 Goal 多窗口自动 Capture/Dream/空闲场景。
5. **R3/R4**：无 TUI/Desktop MindSpace 页面、无 typed protocol/events、无附件摄取/语义向量召回；R3 仍需实现 UI/协议、权限校验、超时未知态与直接用户编辑命令。
6. **平台**：仅 macOS 实测；Windows/Linux 未在本轮真机验证。真实 Obsidian GUI 仍未验。
7. **公开文档**：`docs/MEMORY.md` / `docs/MEMORY.zh-CN.md` 已补充 R2 `[mindspace]` 配置与 CLI 说明；其他概览文档如需要可后续统一。

## 5. 六个问题

1. **R2 是否真正复用了既有 Capture/Dream 生命周期而未复制状态机？**
   是。Capture 队列/lease/重试/恢复使用 `CaptureStore` 新增模拟 layout 的同一实现；Dream claim/plan/lease 复用 `ConsolidationStore`（新增 external plan 表/API）；Vault 提交完全经 R1 Proposal/KnowledgeCommitAuthority。App 层只做路由、模型结构化输出校验、调度与展示/CLI。

2. **Dream 是否绝不直接写 Vault，且模型不能自批/伪造证据？**
   是。Dream 只调用强制工具 `record_mindspace_proposals`；schema 拒绝模型 risk/base 字段；宿主校验证据属于本次 claimed 批次、解析真实 base revision/hash、限制路径/大小/secret/forget 指纹并计算风险；low_auto 仅 inbox create；只有 `commit_proposal` 经 CAS + intent 恢复写 Vault。测试覆盖伪造证据、越界路径、拒绝抑制、人工编辑冲突。

3. **单后端路由与开关回滚是否可靠，旧记忆是否完全不受影响？**
   是。`[mindspace].enabled` 默认 false：旧 Memory 测试全部通过、无 MindSpace 目录/状态；启用时只允许 MindSpace 注入/Capture，未初始化/冲突 fail closed 无 legacy fallback；热切换 legacy→mindspace→legacy 无双向写出/回填；旧数据不迁移不修改。

4. **跨 Session Recall 是否真实进入模型 Prompt，而不是单元测试幻觉？**
   是。App 集成通过 provider 请求体断言 MindSpace brief、Node/Source 引用且无 legacy 注入；真实 DeepSeek App 与真实 `leveler` 二进制 daemon 均在新 Session 无历史条件下复述随机口令；归档节点不进入 recall；内存文本按不可信数据框定。

5. **自动调度、崩溃恢复、隐私/遗忘是否可证明？**
   已证明的范围：turn settle 入队与 Capture commit/import 崩溃恢复、持久 external plan 无模型重调恢复、provider 503 保留重试且无假 Proposal、idle/daily/weekly 调度标记、secret canary 不落 state/archive、forget 后重新捕获/提案被抑制、审批 hash/状态机/幂等、同进程并发 CAS 20/20。缺口：真实 Goal 多窗口调度、FullAccess shell 写路径、R2-13 直接笔记。

6. **R3/R4 是否已按边界就绪且未被提前实现？**
   R2 未进入 R3 UI/协议或 R4 附件/语义检索；`r3-interface-readiness.md` 列出可复用 app/CLI 接口与 R3 必须新增的 typed commands/events、权限、超时 unknown、重连与用户直接编辑路径。R1 索引/知识源仍是唯一知识真源。

## 6. 主线集成与清理记录

- **IMPLEMENTATION COMPLETE**：R2 功能/测试/文档完成于 `mindspace-r2`。
- **VALIDATION COMPLETE**：分支与合入后 `main` 均在干净提交树重跑确定性套件、真实 DeepSeek App 闭环与真实 `leveler` 二进制 daemon+CLI 闭环，全部 PASS；主线上日志保存在 `evidence/final-main-*.log`，来源见 `evidence/final-main-provenance.txt`。
- **COMMITTED / INTEGRATED**：`main` 从 `8380b4f2fb5c2c3c5854001d851e9b7c94539b93` 以 `--ff-only` 快进到 `5b148f2042f64cad59a588d21ce1b677ad9b173c`（无 merge commit）；随后本文件与 `final-main-*` 证据的 docs-only 提交落在 `main`（不改变编译源码）。
- **INSTALLED（未替换）**：本轮没有替换 `/opt/homebrew/bin/leveler`；本机安装仍为 `1.0.30 (c78171b74cdb)`。
- **RELEASED（否）**：未 Push、未 Tag、未 Release。
- **R2_CLEANUP**：临时 worktree `/Users/mengmian/Develop/app/CodeLeveler-mindspace-r2` 已移除，分支 `mindspace-r2` 保留；无残留未归属源码修改（`main` 仅 docs/evidence 变更）。
