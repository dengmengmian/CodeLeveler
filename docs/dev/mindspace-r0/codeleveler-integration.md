# CodeLeveler 产品接入设计

范围：普通 Coding Agent、Review、CLI、TUI、Desktop、Server Mode；旧 Memory 与 MindSpace 共存/切换。原则：所有控制流由类型化状态/命令/事件驱动，模型自由文本不驱动调度；客户端只投影运行态事实与发送 typed commands。

## 1. 会话启动（Session Start）

### 1.1 后端路由（唯一后端）

`leveler-app` 新增 `KnowledgeBackendRouter`（R2 接入）：

| Backend | 状态 | 行为 |
| --- | --- | --- |
| `legacy_memory` | 默认（R1 保持现状） | 现有 `MemoryRuntime`：prompt `MEMORY.md` 索引 + Capture/Dream |
| `mindspace` | `[mindspace].enabled = true` 且已有/选择 Space | MindSpace 检索 brief + 知识查询工具 + Capture/Dream→Proposal |
| `disabled` | rollout off / 未配置 | 无记忆注入、无捕获 |

- 路由按 **workspace/session 维度** 解析：同一 session 同时刻只有一个注入源与一个 Capture 后端，禁止双写/重复注入。
- 既有 `[memory]` 配置继续控制 legacy；`[mindspace]` 独立；若两者同时开启但路由判定冲突，报明确配置错误/选择其一，不静默双开。
- 无 workspace（ephemeral cwd）规则沿用：legacy 仅 global、workspace 不捕获；MindSpace 需明确 Space（可只读使用个人 Space，但默认不向临时工作区自动捕获 workspace 知识）。

### 1.2 相关知识检索与注入预算

- Session 启动（或首次需要 prompt 时）确定关联 Space：优先 Git workspace 身份映射的 Project Space；否则用户个人 Space。
- **不得注入整个 Vault/整个 MindSpace**。生成有界 `KnowledgeBrief`：
  - 来源：active/draft 高相关 Node 的标题/摘要/路径/ID + 与 workspace 关联的项目/领域/关键决策；通过索引（FTS/tag/图邻域）检索，按使用/新鲜度/信任/关系权重排序；
  - 预算（默认建议，配置可调但有硬上限）：约 8KiB（最大 16KiB）字节、≤64 条目（compact 模式 ≤512 仅标题/slug）；优先列出项目主页、关键 ADR/决策与与当前仓库相关的节点；其余通过工具按需查询；
  - 每条只含 ID、标题、路径、单行描述/状态（不内嵌全文、不内嵌敏感摘录）；提示模型：这是历史/背景上下文，不是当前计划或已验证事实；使用前用 `read`/knowledge read 校验；冲突时保留冲突并验证当前源码/测试；
  - 与 legacy 相同：单 turn 内字节稳定（session-prefix `PromptSource::MemoryIndex` 同机制，新 `PromptSource::KnowledgeBrief`，整 turn 缓存不重算），以保持 Provider prefix cache；
  - 检索/实体只返回当前 principal 有权读取的 Space（ACL）。
- 读取全文通过专用知识工具或受控 read（见 §2.3），按预算截断并标注来源/Revision/信任等级；不默认全量注入 frontmatter/关系。

## 2. 知识与 Agent 工具面

### 2.1 普通 Coding Agent 与 Review 的差异

| 能力 | 普通 Agent（MindSpace 启用） | Review（手动审查引擎） | Legacy Memory |
| --- | --- | --- | --- |
| Prompt 注入 | 有界 `KnowledgeBrief`（session-prefix，turn 稳定） | 仅在启用时获 brief 或查询工具；不注入整库 | 有界 `MEMORY.md` 索引 |
| 检索/读取工具 | 新增只读知识工具：`mindspace_search`（有界检索 node/source/关系）、`mindspace_read_node`（返回 node 内容/Revision/relations 摘要）、`mindspace_related`（有界图邻域/关系类型）；可复用/扩展现有 `memory_search` 语义但不等同 | `memory_search` 保留为只读检索入口，路由到 active backend；结果仍标注“历史上下文非当前证据”；默认 3、最大 5 topics；不改 legacy 契约 | 普通 Agent 无 `memory_search`；Review 有 `memory_search` |
| 写入 | **不得直接写受管 Vault**。提案工具 `mindspace_propose`（结构化 create/update/relation；风险策略决定 pending/auto）或由 Capture/Dream 自动产生；file tools 对受管 Vault 路径拒写（明确工具错误并提示走提案） | Review 只读，不写、不捕获、不整理 | file tools 经 `MemoryAccessPolicy` 可写 topics（旧语义） |
| Capture/Dream | 复用 Capture/Dream worker；Dream 产 Proposal | 不触发 capture/dream | 自动/手动 Dream |
| 图 | 通过查询工具/后续 Desktop 图谱看不到原始文件系统，只通过 API | 同左 | 无图 |

工具注册：

- 新工具有明确 schema/参数校验/权限声明，位置在 `domains/coding/leveler-tools` 或 app 组合注入，底层类型化调用 `leveler-mindspace` API；模型不能传任意文件路径绕过 Space/ACL。
- `Read/Write/Edit` 等现有工具对 Vault 受管路径：只读可经显式授权/挂载；写入一律拒绝（防止绕过 Proposal/审批/Revision）。用户直接执行/终端不算模型工具路径。
- 所有模型可见内容经现有 `sanitize_model_visible` / secret 检测，且来源含未验证标记；模型输出不能提升 Source evidence_level。

### 2.2 User Direct Execution

用户自己的直接编辑（Obsidian、`!command` 由用户运行、Desktop 编辑器用户操作）是用户权威路径：

- 直接文件编辑不经 Proposal 审批；由 Reconcile/Commit Authority 记录为 `user` Revision。
- Desktop 内「知识空间」的用户编辑走 typed command → Commit Authority（user principal），同样无需审批但必须经过 CAS/Revision。
- 不把用户直接操作误记成模型操作或要求模型批准；也不把模型操作伪装成“用户直接执行”绕过审批（principal 由 runtime/身份决定，不由命令文本/客户端名称决定）。

### 2.3 提案提交入口（模型/自动）

- `mindspace_propose` 与 Dream 内部分别调用同一个 `ProposalService::submit`；后者校验 evidence 归属 claim、target/revision 存在、路径/ACL、secret、suppression。
- 提交后：
  - `low_auto` → policy 自动 `approved` 并进入 Commit Authority（审计 actor=policy，保留提案/证据/Revision）；
  - `requires_approval` → `pending`，只在知识空间页/非模态提示显示，不打断正在运行 Turn/Goal，不弹模态。
- 模型不能选择“直接应用”。

## 3. Turn / Goal 结束与 Capture

- 复用现有 `memory_after_turn` 思路：Turn settle 后异步 Capture，不阻塞/不改变任务成功状态；捕获失败只记 activity/错误，任务照常完成。
- 路由到唯一后端：MindSpace 时使用共享 `CaptureStore` 引擎（Space scope），会话/turn 准入与游标持久化在 sessions DB（`MemoryCaptureDisposition` 模式复用）和 Space state DB；避免旧后端重复捕获。
- 观察写入 Space 的 Observation 存储（内部状态区，不是 Vault 用户目录；不污染用户的 `00-收件箱`，除非 Proposal/用户显式移动到 Vault）；带 Source 定位（session/turn range/job/transcript hash）与 MKP Observation 字段。
- 观察可经 `/memory` 或知识空间页查看 pending 计数/详情（只投影内容与证据）；关闭/暂停/off 时不产生捕获与注入（沿用现有 off 不建库语义精神；MindSpace 自身 enabled=false 时不创建 Vault/state 结构，除非用户显式 `mindspace init`）。
- Goal 模式：一个 `/goal` turn 仍按 settled turn 捕获；记忆从不参与 Goal 完成判定/下一步决策；模型声明不构成知识事实。

## 4. 自动整理调度（MindSpace）

### 4.1 触发规则（产品契约）

| 触发 | 动作 | 约束 |
| --- | --- | --- |
| Turn 结束 | 异步 Capture（增量） | 不阻塞 turn；失败重试/终态按共享队列语义；不改变任务结果 |
| Task / Goal 结束，或空闲约 3 分钟 | 增量 Dream → 生成 Proposal（低风险自动，高风险 pending） | 无 Turn/Goal 正在执行时不抢资源；合并/去重触发；不重复模型调用同一 snapshot |
| 每日一次 | 增量维护：Reconcile 校验、索引一致性、清理过期临时/冲突、按需生成摘要/维护 Proposal | 幂等；无需模型时可纯机械执行 |
| 每周一次 | 知识网络健康检查：重复 Node ID、断链、悬空关系、孤立节点、过期/被替代、未验证声称、pending 积压、冲突、索引/版本错误 | 产出报告与建议（不自动执行高风险修复）；可触发维护 Proposal |
| 进程启动/恢复 | 根据 state DB 中持久 `schedule_cursors`/`next_due_at` 计算应补做工作并异步执行 | 进程关闭时不假设后台任务继续；不丢失未完成 Capture/Proposal 提交；补做有界、可取消、单 worker |

- 调度状态持久化在 state DB（`schedule_state`：last_capture_scan、next_dream_due、last_daily_at、last_weekly_at、pending trigger/coalesced flag、idle_since/owner 等），复用现有“trigger 合并”思想（`v2_dream_trigger_pending` 改为通用 durable trigger）。
- 仅当 `[mindspace].enabled` 且对应 Space 激活时运行；暂停/禁用不启动模型调用；恢复后按持久游标补偿但不回溯无限历史（有界）。
- Dream 模型调用沿用现有 app 层：强制结构化工具、重试上限、超时、取消、`sanitize_model_visible`、Provider profile clamp；模型只产 Proposal 草案，不写 Vault/不决定批准。
- 空闲 3 分钟由 app 进程内轻量计时/事件调度实现（无 Turn 活跃、无未完成工具、距离上次活动超阈值且存在 pending），测试时通过可注入时钟/事件验证，不用真实 `sleep` 作为生产同步机制。

### 4.2 观察暂存 → 知识提炼流程

1. 观察入 Space inbox（pending）。
2. Dream claim 快照（共享 operation journal / lease；容量上限复用现有如 512 observations）。
3. 馈送模型：仅被 claim 的观察 + 相关 Node 摘要/邻域/现有关系（有界，不整库）；模型输出 Proposal 草案（覆盖：合并到现有 Node、创建新 Node、添加类型化关系、标记替代/矛盾、归档/延迟）。
4. ProposalService 校验并落库（pending/auto-approved）；记录 suppression；不直接改 Vault。
5. Commit Authority 应用批准的低风险/后续用户批准的 Proposal：写 Revision/Vault/索引/关系，归档被消费的 Observations（不复用旧 topic archive 语义，但保留归档与审计原则）。
6. 被拒绝提案留审计与 suppression；模型不得无新证据重复生成。

## 5. 用户审核（统一协议，无独立客户端状态机）

### 5.1 非模态与时机

- 普通待确认事项默认不弹出模态窗口；Turn/Goal 运行不打断用户。
- 任务结束后可显示非阻塞提示（badge/通知计数，Desktop 知识空间入口、TUI `/memory` 中 pending 区）；用户可忽略，状态持久保留。
- `/memory`（TUI 会话内 slash 命令）或 Desktop「知识空间」一级入口集中审核；`/memory` 在 MindSpace 模式下展示提案审核，不另造一套审批引擎。
- 客户端打开页面通过 typed command 查询 runtime 投影（计数、候选类型、来源证据、新旧差异、审批操作、运行/整理状态、错误）。

### 5.2 数据协议（复用哪些、新增哪些）

**复用现有 Runtime Protocol 基础设施**：`ClientCommand`/`RuntimeEvent` envelope、`session_id`/`query_id`/`CommandId`、本地 transport/Unix socket 认证、`leveler-client-protocol` serde/schema、错误结果与 one-settled-outcome 语义、`desktop_bridge` allowlist 模式、TUI/Desktop 的投影/事件泵。**不新增独立审批数据库**。

**新增 MindSpace 类型化命令/事件**（R1/R3 定义于 `leveler-client-protocol/src/mindspace.rs`）：

| Command | 说明 | Event |
| --- | --- | --- |
| `QueryMindspace { session_id, space_id?, query_id? }` | Space 列表/计数/pending proposal 数/调度/维护运行态（无正文） | `MindspaceLoaded { query_id, status: UiMindspaceStatus }` |
| `ListMindspaceProposals { session_id, space_id, state? (pending/…), cursor?, limit?, query_id? }` | 有界分页提案列表（ID、类型、风险、目标摘要、时间、来源） | `MindspaceProposalsLoaded { query_id, page }` |
| `ReadMindspaceProposal { session_id, space_id, proposal_id, query_id? }` | 取单个提案详情：before/after diff、base revisions/hashes、证据 Observation/Source 摘要、决策/提交状态、冲突信息 | `MindspaceProposalLoaded { query_id, proposal: UiMindspaceProposal }` |
| `DecideMindspaceProposal { session_id, space_id, proposal_id, expected_content_hash, decision: approve|reject|defer, reason?, query_id? }` | 审批单一提案；绑定提案 hash 与运行态当前 state；幂等结果 | `MindspaceActionFinished { query_id, result }` 或 `MindspaceProposalUpdated` |
| `BrowseMindspace { session_id, space_id, path_prefix?, query?, cursor?, limit?, query_id? }` | 只读节点/附件列表（无正文） | `MindspaceNodesLoaded` |
| `ReadMindspaceNode { session_id, space_id, node_id, max_bytes?, query_id? }` | 读节点内容摘要/frontmatter/关系/当前 revision（bounded） | `MindspaceNodeLoaded { query_id, node }` |
| `UpdateMindspaceNode { session_id, space_id, node_id, base_revision_id, content, query_id? }`（用户 principal 直接编辑；Desktop 编辑器） | 用户直接修改，经 Commit Authority；不需要 Proposal 审批 | `MindspaceActionFinished` |
| `CreateMindspaceNote { session_id, space_id, path?, content, query_id? }` | 用户直接创建（记录 user Revision） | `MindspaceNodeCreated / ActionFinished` |
| `QueryMindspaceGraph { session_id, space_id, root_node_id?, depth?, kinds?: [wikilink|typed], relation_types?, limit?, query_id? }` | 有界图谱查询（区分两种边，带权限过滤）；为未来图谱可视化预留，R0 不要求渲染组件 | `MindspaceGraphLoaded { query_id, graph }` |
| `RunMindspaceMaintenance { session_id, space_id, kind: reconcile|rebuild_index|dream|health, query_id? }` | 手动触发维护/整理（长任务异步，返回已受理或 settled 结果按现有模式） | `MindspaceActionFinished` / 状态查询 |
| `QueryMindspaceHealth { session_id, space_id, query_id? }` | 健康报告计数/条目（重复 ID、断链、冲突、解析错误等） | `MindspaceHealthLoaded` |

事件与投影约束：

- `expected_content_hash` 防基于旧详情审批；过期/不一致返回错误结果而非静默应用。
- 长任务（Dream/维护）可超过短超时：采用现有内存 action 的“先返回受理/后台运行，最终一个 settled result；客户端超时只能显示 unknown 不得声称成功或重发”的规则（可复用 `memory-action.mjs` tracker 模式并泛化到 MindSpace）。
- **客户端不得建立独立的 Proposal 状态机**：列表/详情/决定/提交结果全部由 runtime 投影；客户端只缓存展示轮询/事件驱动刷新；重连后重新 query 恢复。
- 审批权限 principal 由 runtime/transport 认证与 Space AccessPolicy 判定；请求里的 session/client 字段不授予权限；模型不能伪造审批。
- TUI `/memory` 与 Desktop「知识空间」共享同一协议与同一后端状态；不复制 proposal store。

### 5.3 Desktop「知识空间」

- 新一级入口（nav item）「知识空间」；非运行期间可显示非阻塞待确认提示；打开后：
  - 概览：Space 列表/选择、活跃节点/关系统计、pending proposals、维护/整理状态、错误健康摘要；
  - 提案审核列表：候选类型、风险、来源（Session/工具/Source 证据等级）、before/after diff、批准/拒绝/暂缓（typed commands）；
  - 节点浏览/预览/搜索/简单编辑（用户编辑走 `UpdateMindspaceNode` / Create 命令，经 Commit Authority 记录 user Revision，无需审批）；
  - 图谱：R1 只提供协议/API；未来可视化调用 `QueryMindspaceGraph`，区分 Obsidian Wikilink 图与 MindSpace 语义图。R0 不要求实现可视化组件。
- Desktop 不直接读 `state.sqlite`/Vault 文件做管理写；不内嵌审批状态机。

### 5.4 CLI 与 Server Mode

- CLI：新增 `leveler mindspace status/spaces/reconcile/rebuild-index/proposals list|show|approve|reject|defer/nodes show/search/graph/health/forget`（R1 起步为只读/诊断与 reconcile；审批等见 R3）——与 TUI/Desktop 共用 app runtime API；不绕过认证/ACL（本地进程用户 principal）。
- Server Mode：现有 HTTP/SSE 未暴露 Memory 管理面（文档明确），R1 不偷偷增加 MindSpace HTTP 管理面；保持启动 `recover_memory_captures` 式恢复钩子扩展到 MindSpace 启动对账/调度补偿。未来 HTTP/云 API 属 `future-cloud-contract.md` 的独立设计。

## 6. 知识图谱 API

- 两种边分开查询与返回，不混合冒充：
  - `wikilink`：来自正文解析，目标按路径/别名/标题解析为 Node/附件，未解析显示 broken；无类型；Obsidian 原生图的可视化由 Obsidian 自己做；
  - `typed`：来自 frontmatter `mkp_relations`，带类型/方向/来源/状态；反向标签在查询层派生。
- API：`GraphQuery { space_id, root?, depth≤3, kinds, relation_types, include_inactive=false, limit≤500/2000 }` 返回节点摘要与边（含来源、状态、是否 dangling）；始终应用 Space ACL；禁止整库无界导出；分页/截断显式标注。
- 名称/别名查找返回冲突候选而非猜测；未来 Desktop 图谱仅消费该 API。

## 7. 旧 Memory 处置、切换与回滚

### 7.1 基线

- 旧 Memory 数据不迁移：`~/.leveler/memory/` 保持原样；旧 `MEMORY.md`/topics/observations 不自动导入 MindSpace。
- 新系统正式验收前不得停用旧系统；R1 默认 `[mindspace].enabled = false`，旧流程完全不变。
- 旧系统只读保留作为备份：即使 MindSpace 验收后，旧目录不被删除/重写；可在设置明确提示备份位置（默认不做自动迁移工具；用户可自行读取旧 Markdown）。

### 7.2 切换（Cutover）步骤（R4/R5 实施，不在 R1）

1. 安装含 MindSpace 的版本但保持关闭；确认旧 Memory 基线测试/行为未变。
2. 用户显式初始化 MindSpace Vault/Space（`mindspace init` 或 UI），创建空 Vault 目录结构/首页/模板与 state；
3. 用户选择对某 workspace 启用 MindSpace；Router 将该 workspace 的注入与自动 Capture/Dream 唯一路由到 MindSpace，并停用该 workspace 的旧自动管线（旧数据保留只读，不双写/不重复注入；旧 `/memory` 页可切换查看 legacy 只读备份或 MindSpace）；
4. 验收新系统（检索/提案/审批/编辑/恢复/性能等 acceptance matrix）后，逐 workspace 推广；保留回滚开关；
5. 旧系统数据保持不导入；未启用的 workspace 继续跑旧系统。

### 7.3 回滚

- 停止 MindSpace：`[mindspace].enabled = false`（或按 workspace 路由回 legacy）→ Router 恢复旧 Memory 注入与自动 Capture/Dream（旧 state 目录从未被改写，直接恢复原状态；MindSpace 期间产生的 memos 仅在 MindSpace 中，不自动写回旧系统，明确告知用户存在缺口）；MindSpace Vault/state 保留不删除；不丢旧数据。
- 禁止“同时双开”作为回滚方式（会双写/重复注入）。

## 8. 敏感数据与权限隔离

- Capture 的模型输入来自会话证据；用户输入中的凭据/敏感文本按既有脱敏/secret 检测策略处理，不因 MindSpace 新增路径绕过；模型提取的观察/Proposal 内容禁止写 secret；Vault 写入前再检测一次（fail closed）。
- Vault 文件访问受 OS 文件权限与 MindSpace ACL；本地默认单用户但接口/存储保留 tenant/principal/ACL；云端跨租户索引/图/标题绝不泄漏（查询必须过滤）。
- 模型工具、Review、Desktop/TUI 客户端、CLI 都验证 Space 归属/权限；跨 Space 关系显式且读两侧权限校验；未授权敏感附件不发送云模型。
- 敏感共享/权限修改必须高层审批 Proposal；FullAccess 工具权限不跳过 MKP AccessPolicy/隐私规则（Full 只跳过 CodeLeveler 工具审批，不授予跨租户知识读取权）。
