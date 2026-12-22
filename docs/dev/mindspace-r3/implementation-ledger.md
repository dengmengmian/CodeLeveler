# R3 Implementation Ledger

说明：只列 R3 触及的正式源码/协议/测试与文档；内部证据在 `docs/dev/mindspace-r3/evidence/`。所有改动都服务 R3 范围，没有为 R4 新增能力。

| 路径 | 变更 | 责任 / 为什么 |
| --- | --- | --- |
| `capabilities/leveler-mindspace/src/ids.rs` | `iss` 前缀 | KnowledgeIssue 稳定 ID，复用既有 ID/校验规则 |
| `capabilities/leveler-mindspace/src/state.rs` | `knowledge_issues`、`knowledge_issue_events` 表与 API；审计查询；issue CAS/去重/重开/重评恢复 | Attention 的持久真相源；不依赖进程内状态或 Dream Worker |
| `capabilities/leveler-mindspace/src/model.rs` | `Change::ReplaceNode`、`ProposalKind::RestoreRevision`、校验 | 用户编辑/恢复复用同一提案变更与提交验证 |
| `capabilities/leveler-mindspace/src/proposal.rs` | user-origin proposal 创建/批准；ReplaceNode 校验与 apply；恢复映射；低风险策略与预览；reject 从 Conflicted 允许 | 单一状态机/Commit Authority；策略在权威层判定，不信任客户端/模型 |
| `capabilities/leveler-mindspace/src/service.rs` | `auto_commit_low_auto` 策略开关/执行/报告/审计 | 自动提交只在显式开启后经 `commit_proposal` 执行 |
| `capabilities/leveler-mindspace/src/index.rs` | `resolved_wikilink_pairs` | 图谱只读取已解析的真实 Wikilink，不把导航当语义关系 |
| `capabilities/leveler-mindspace/src/user.rs` | 用户笔记创建/更新/恢复、路径/秘密/重复校验、CAS 冲突、Revision 输出 | 用户直接编辑走权威层；绝不绕过 Commit Authority |
| `capabilities/leveler-mindspace/src/lib.rs` | 导出 user/types | 供 App/CLI 使用 |
| `capabilities/leveler-mindspace/tests/r3_direct_and_attention.rs` | 6 项 R3 核心集成测试 | issue 持久化/重评恢复、用户笔记/冲突/修订、秘密/路径门禁、low_auto opt-in、冲突提案重评 |
| `products/codeleveler/leveler-client-protocol/src/mindspace.rs` | R3 typed DTO/常量/上界 | 所有 UI 投影的单一 wire 契约；默认字段保持兼容 |
| `products/codeleveler/leveler-client-protocol/src/command.rs` | 22 个 MindSpace 查询/动作命令，全部带 session/query_id/可选 Space + 哈希/权限字段 | typed protocol 与 request correlation；`session_id()` 覆盖 |
| `products/codeleveler/leveler-client-protocol/src/event.rs` | 15 个 MindSpace 查询/动作/重评结果事件 | 每个请求有明确 settled 事件与 `query_id` |
| `products/codeleveler/leveler-client-protocol/src/version.rs` | protocol minor 1.24→1.25 | 明确 wire 版本变化 |
| `schemas/client_command.schema.json` / `runtime_event.schema.json` / `ui_session_snapshot.schema.json` | schema 重新生成 | 协议唯一真相源，`schema_export` 黄金测试守护 |
| `products/codeleveler/leveler-app/src/mindspace/projection.rs` | 只读投影：状态、节点/修订/搜索、图谱、提案详情/预览/Diff、问题、健康、迁移计划；Applied/Rejected 冲突原因修正 | 宿主投影权威事实，不写状态；限制长度/数量 |
| `products/codeleveler/leveler-app/src/mindspace/r3.rs` | 同步命令处理器（query/actions/notes/issues/layout/auto-commit 等）与 Space 授权打开 | 业务边界：权限、CAS、状态结果；异常返回真实失败 |
| `products/codeleveler/leveler-app/src/mindspace/reassessment.rs` | issue/proposal 受控重评后台任务、持久 op id、重启恢复 | 复用 Organizer 门禁与提案权威，不直接改 Vault |
| `products/codeleveler/leveler-app/src/mindspace/dream.rs` | 记录 defer/conflict issue；应用后执行 opt-in auto-commit | Attention 产生点与自动策略触发点 |
| `products/codeleveler/leveler-app/src/mindspace/mod.rs` | 恢复流程、活动聚合、自动提交、重评任务登记 | 生命周期/恢复归 Runtime 所有者 |
| `products/codeleveler/leveler-app/src/interactive.rs` | 分发全部 MindSpace 命令；`QueryMemory` MindSpace 路由；`RememberMemory` MindSpace 直写；重评异步事件 | 客户端只提交 typed 命令；`/remember` 不写 Legacy |
| `products/codeleveler/leveler-app/tests/mindspace_integration.rs` | R3 集成测试（原 15 项 + 新增 Space 授权/Applied 冲突回归 = 16 项） | 验证真实 App/runtime 闭环 |
| `products/codeleveler/leveler-cli/src/desktop_bridge.rs` | Desktop bridge 对 MindSpace 命令的 allowlist、ID/hash/长度/分页/路径校验 | 边界拒绝畸形或越界 IPC；授权仍在 Runtime |
| `products/codeleveler/leveler-cli/src/cli.rs` / `mindspace_cmd.rs` | `mindspace notes/issues/auto-commit` 命令 | 本地用户诊断/操作经同一权威 |
| `products/codeleveler/leveler-cli/tests/mindspace_commands.rs` | CLI notes/edit/restore/conflict/auto-commit 端到端测试 | CLI 契约回归 |
| `products/codeleveler/leveler-tui/src/mindspace.rs` | `/memory` MindSpace 模式状态、查询关联、键交互、渲染、动作超时 unknown | 不直读 SQLite/Vault；所有操作走 typed 协议 |
| `products/codeleveler/leveler-tui/src/memory.rs`、`run.rs`、`state.rs`、`i18n.rs`、`reducer/runtime_apply.rs`、`lib.rs` | 模式切换、事件路由、重置、文案、失败恢复 | 保留 Legacy `/memory` 路径，激活时切换 MindSpace |
| `products/codeleveler/desktop/src/knowledge.mjs` | 知识空间模块（总览/笔记/审批/待处理/图谱/设置） | 只投影协议/提交 typed 命令；轮询与事件关联；超时未知不重放 |
| `products/codeleveler/desktop/src/renderer.mjs`、`index.html`、`styles.css`、`main.cjs` | 一级入口、页面生命周期、事件接入、资源白名单 | 复用现有 UI/权限/事件通道，不加第二后端 |
| `products/codeleveler/desktop/src/security.cjs` | IPC allowed set 与 MindSpace shape/边界校验 | 阻塞无关字段、畸形 hash/id、越界分页等 |
| `products/codeleveler/desktop/test/security.test.mjs` | MindSpace IPC 安全测试 | 确保边界校验回归 |
| `products/codeleveler/desktop/scripts/r3-*.mjs` | 三套可复现验收脚本 | 确定性 Desktop、Attention/冲突、真实 Provider Desktop |
| `docs/dev/mindspace-r3/tui_pty_acceptance.py` | 真实 PTY TUI 验收 | 可复现 TUI 完整闭环 |
| `docs/dev/mindspace-r3/obsidian-validation.mjs` | 真实隔离 Obsidian 验收 | 独立 HOME/user-data-dir/Vault |
| `.gitignore` | 允许跟踪 `docs/dev/mindspace-r3/` 报告与证据 | 保持内部文档边界同时让 main 包含交付物 |

## 单真相源与边界核对

- 状态/Revision/Proposal/Issue/Index 只存 `state.sqlite` + Vault + blobs；客户端无独立权威状态副本。
- `MindSpaceService::commit_proposal` 是唯一写入 Vault/Revision/Index 的入口；user note、auto-commit、Dream 提案均调用它。
- 权限：principal/policy 在宿主检查；客户端 `space_id` 只是请求目标，不构成授权。
- Legacy/MindSpace 路由仍由 `KnowledgeRoute` 单后端决定；本 R3 未改变 R2 路由。
- FullAccess Shell 不新增 Vault Shell 拦截，保持原样。
