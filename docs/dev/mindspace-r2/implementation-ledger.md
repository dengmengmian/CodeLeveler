# R2 Implementation Ledger

原则：复用 R1/R0 原语与既有 Capture/Consolidation 状态机，不复制第二套队列/租约/提交状态机；新增代码只在宿主负责的路由、结构化输出契约、风险策略与调度层。

## 1. 共享能力扩展（无复制状态机）

| 文件 | 变更 | 原因 |
| --- | --- | --- |
| `capabilities/leveler-memory/src/capture_store.rs` | 新增 `ObservationFormat`（`LegacyV2` / `MkpV1`）与 `CaptureScopeLayout`（root/state_db/inbox_relative/format/legacy_projection）；`CaptureStore::open_with_layout`；MKP observation frontmatter（含 `statement` 与 `body` JSON）；恢复元数据识别 MKP；disabled legacy projection 不写 `MEMORY.md`/legacy index | 同一队列/游标/租约/崩溃恢复服务两套布局；legacy `open`/`open_with_clock` 适配旧布局，旧测试不变 |
| `capabilities/leveler-memory/src/consolidation.rs` | 新增 `consolidation_external_plans` 表、`persist_external_plan` / `external_plan` / `has_pending_external_plan` / `complete_external_plan`；`reconcile` 清理已完成外部计划的遗留源文件 | Dream 结构化 Proposal 计划复用既有 claim/lease/generation/plan_hash 状态机；完成时归档 observation 而不写 legacy topics |
| `capabilities/leveler-memory/src/consolidation_tests.rs` | `external_proposal_plan_reuses_claim_lease_and_archives_observations` | 证明外部计划幂等、冲突、完成归档与不重领 |
| `capabilities/leveler-memory/src/lib.rs` | 导出新布局/格式类型 | App 使用 |

## 2. MindSpace 能力补强

| 文件 | 变更 | 原因 |
| --- | --- | --- |
| `capabilities/leveler-mindspace/src/ids.rs` | `deterministic_id(prefix, namespace, input)` | 捕获导入、提案操作与恢复幂等需要确定性 MKP ID |
| `capabilities/leveler-mindspace/src/state.rs` | `proposal_operations` 唯一约束（space, operation_id）；`find_proposal_by_operation`；`list_observations` | create_proposal 操作幂等；R2/CLI 观测检查 |
| `capabilities/leveler-mindspace/src/proposal.rs` | create_proposal 按 operation_id 幂等；拒绝 suppression target 以 path 为稳定身份（忽略重新生成的 create node_id）；forget 归一化文本/路径抑制检查在提案内容与路径上生效；commit 后若 index 缺失则自动从权威 state/Vault 重建 | 防止 Dream 重放/重建绕过拒绝与遗忘；保证提交后立即可被生产 recall 查询 |
| `capabilities/leveler-mindspace/src/service.rs` | `recall` 有界只读查询（状态校验/hash 校验/UTF-8/来源摘要）；commit_proposal 重建缺失 index | 真实模型 Prompt 的有界知识召回 |
| `capabilities/leveler-mindspace/src/forget.rs` | `normalized_text_fingerprint` / `is_text_suppressed`；forget Node 时记录正文行与全文的归一化指纹 | Forgotten 内容不被后续 Capture/Dream 以改写形式复活 |
| `capabilities/leveler-mindspace/src/exchange.rs` | 同路径进程内写锁包裹 `write_prepared` | 修复高并发同 base 写入时 0 winner 的竞态（R2 并发实测暴露）；跨进程提案写入仍由 ScopeLease 串行 |

## 3. App 运行时接入

| 文件 | 变更 | 原因 |
| --- | --- | --- |
| `products/codeleveler/leveler-app/Cargo.toml` | 增加 `leveler-mindspace`、`serde_yaml` | 组合根接入 MindSpace |
| `products/codeleveler/leveler-app/src/mindspace/mod.rs` | `MindSpaceSettings`、单后端路由 `KnowledgeBackend`/`KnowledgeRoute`、workspace 绑定/解析、Capture worker、inbox 导入恢复、自动 Dream 触发、idle/daily/weekly ticker、重启补偿、recall brief、文件工具访问策略安装、Application 诊断/调度入口 | R2 宿主编排；不复制持久状态机 |
| `products/codeleveler/leveler-app/src/mindspace/observation.rs` | MKP 捕获文件解析/导入为 `Source`（`agent_session_turn`，`evidence_level=claimed`，locator 含 session/job/turn/ordinal/capture_file）与 `Observation`（`pending`，content_hash 绑定 statement/body）；确定性 ID；幂等保留已有状态；secret 再次投影/拒绝；forget 抑制 | Observation/Source 真实性、隐私与崩溃恢复 |
| `products/codeleveler/leveler-app/src/mindspace/dream.rs` | 强制工具 `record_mindspace_proposals`、严格模型 Schema（拒绝模型自带 `risk`/未知字段）、宿主归一化 `ProposalDraft`、base revision/hash 绑定、证据必须属于本次 claim、路径/大小/secret/forget 校验、稳定 create-node/path 关系 ID、低风险仅 `00-收件箱/` 的 `create_node`，其余 `requires_approval`、外部计划持久化与应用、reject suppression 跳过、观察状态 claimed/proposed/archived 结算 | Dream→Proposal 治理闭环与安全边界 |
| `products/codeleveler/leveler-app/src/mindspace/recall.rs` | 查询提取（输入 journal 优先，transcript 回退）、R1 AND token 查询的受限逐词 fallback、有界 brief 渲染、已归档/删除排除、稳定 Node/Revision/Source 引用、不可信数据提示、secret 投影 | 跨 Session 真实 Prompt recall 与 Prompt Injection 边界 |
| `products/codeleveler/leveler-app/src/mindspace/access.rs` | `MindSpaceVaultPolicy`（`MemoryAccess`）：拒绝文件工具写 Vault/state/旧 memory；state/旧 memory 读取拒绝；Vault 读取允许但写必须经 Commit Authority | 满足“模型/file tool 不能绕过 Commit Authority 直接改 Vault” |
| `products/codeleveler/leveler-app/src/lib.rs` | Application 持有 `mindspace`；`compose_tool_surface` 单后端注入/策略；`engine_for_session_with_query`（内部传递当前 prompt query）；Drop 取消 worker | 路由与 recall 接入；默认路径不改变 |
| `products/codeleveler/leveler-app/src/memory/capture.rs` | `memory_after_turn` / `recover_memory_captures` 在 MindSpace 启用时路由到新后端并禁用 legacy fallback；抽取辅助函数 `pub(crate)` 复用（extract/sanitize/fail/release） | 复用既有模型提取与租约释放逻辑，不复制 Capture 提取器 |
| `products/codeleveler/leveler-app/src/session.rs` | 会话/续跑入口将当前用户文本作为 recall query 传入引擎构建（不改变外部 `engine_for_session` 签名） | turn 起始时 turn 行尚未落库，输入文本由宿主直接提供 |
| `products/codeleveler/leveler-app/src/global_config.rs` / `lib.rs` / `config_manager.rs` | 新增 `[mindspace]` 配置解析/默认值/配置代次 diff/标签 | 显式启用；默认禁用；相对路径仅允许在 Leveler home 内解析 |
| `products/codeleveler/leveler-app/src/interactive.rs` | shutdown 取消/等待 MindSpace workers | 正常退出释放租约 |

## 4. CLI 与架构

| 文件 | 变更 | 原因 |
| --- | --- | --- |
| `products/codeleveler/leveler-cli/src/cli.rs` / `mindspace_cmd.rs` | 新增 `mindspace observations` 与 `mindspace proposals list/show/approve/reject/defer/resume/commit/history`；approve/reject/defer/resume 支持 `--hash` 绑定校验；commit 走 `MindSpaceService::commit_proposal`（KnowledgeCommitAuthority） | R2 最小本地治理 CLI，不绕权限/状态机 |
| `.leveler/architecture-boundaries.json` | `leveler-runtime-host`/`leveler-server` 的 transitive `allowed_internal` 增加 `leveler-mindspace`（经 `leveler-app`） | 组合根新增能力后的产品宿主依赖边界；Runtime/Coding Domain 仍禁止依赖 MindSpace（`runtime-domain-no-mindspace` 保留） |

## 5. 测试新增

- `products/codeleveler/leveler-app/src/mindspace/*.rs` 单元：MKP 解析/拒绝、模型 plan 风险字段拒绝、伪造证据/越界路径、拒绝抑制、Dream normalization。
- `products/codeleveler/leveler-app/tests/mindspace_integration.rs`：真实 Application 闭环 10 项（Capture→Dream→Proposal→Commit→Recall、高风险审批、人工编辑冲突、Forget 复活抑制、重启恢复、外部计划无模型恢复、文件工具 Vault 写保护、secret 脱敏、Prompt Injection framing、Provider 故障保留重试）。
- `mindspace_scheduler.rs`（idle/daily/weekly）、`mindspace_disabled.rs`（默认 legacy 不变）、`mindspace_fail_closed.rs`（未初始化 fail closed 无 fallback）、`mindspace_switch.rs`（legacy↔MindSpace 切换不双写/不回填）。
- `products/codeleveler/leveler-app/tests/mindspace_real_provider.rs`、`products/codeleveler/leveler-cli/tests/mindspace_real_product.rs`（默认 ignored；真实 DeepSeek；后者驱动真实 `leveler` 二进制 daemon 与 CLI 提案命令）。
- `products/codeleveler/leveler-cli/tests/mindspace_commands.rs` 新增真实二进制提案审批/提交/审计 CLI 测试。
