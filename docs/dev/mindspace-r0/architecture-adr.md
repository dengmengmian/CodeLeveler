# ADR: MindSpace V1 架构与职责边界（R0 定稿）

- 状态：**Accepted (R0)**；实现状态：**未实现（R1 起分阶段）**
- 日期：2026-12-22
- 基线：CodeLeveler `c78171b74cdbe4b3860285ee9cf25080f61e2991`
- 相关：`docs/ARCHITECTURE.zh-CN.md`（通用 Agent Runtime ADR-0001）、`reuse-and-coupling-ledger.md`、`future-cloud-contract.md`

## 1. 问题与目标

CodeLeveler 现有 `leveler-memory` 已验证一套可持续运行的后台记忆管线：持久 Capture 队列、租约/恢复、Dream 整理、词法索引、文件访问策略、hash 绑定遗忘与 UI 投影。但它只管理“全局/工作区两个目录里的 topic Markdown 与观察收件箱”，没有稳定知识身份、类型化关系、来源与证据等级、修订历史、审批提案、人类直接编辑兼容、附件/文档与未来多用户能力。

MindSpace 的目标是在**不复写 Memory Runtime、不破坏现有 Coding Agent 行为**的前提下，建立：

1. 人类可读可编辑、兼容 Obsidian 的本地 Markdown 知识 Vault；
2. 由 AI 自动 Capture/Dream、受控审批、可追溯来源与版本的知识网络；
3. 独立于 Desktop 的知识协议与存储 API，可供未来云端多租户复用；
4. 可选能力边界：不成为 General Agent Runtime 的强制依赖，不进入 Coding Domain 策略。

## 2. 候选方案比较

| 维度 | A：直接扩展 `leveler-memory` | B：`leveler-memory` + `leveler-mindspace`（推荐） | C：抽出通用记忆契约层 + MindSpace 组合 |
| --- | --- | --- | --- |
| 职责清晰 | 差：通用队列/索引与 Obsidian/Vault/Proposal/文件解析混在一个 crate | 好：引擎职责 vs 知识管理域清晰 | 理论最好，但引入第三层 |
| 状态所有权 | 单一但膨胀；legacy 与 MKP 状态混在一起 | 两个 crate 各有明确真源；共享执行原语唯一 | 需要定义多组 trait/注册表 |
| 复用性 | 其他消费者被迫携带知识域依赖/特性 | 通用消费者继续只依赖 `leveler-memory` | 需要维护新公开契约与版本 |
| 维护成本 | 高：改动知识模型易影响 legacy memory | 中：跨 crate 接口边界需稳定契约 | 高：额外 crate、trait、泛型与适配器无真实第二后端验证 |
| 性能 | 无明显优势 | 无额外运行时开销；同进程直调 | 抽象层无性能收益 |
| 未来云端扩展 | 会把 Obsidian/文件细节带进云适配 | 在 `leveler-mindspace` 边界上接不同存储适配器 | 契约层可扩展，但无当前消费者驱动 |
| 对现有 Runtime/产品规则 | 风险高（leveler-memory 已是 leaf capability） | 符合“可选能力/领域归领域”规则 | 违反“新增 crate/trait 须有真实第二消费者与依赖倒置需要” |

### 决策

**采用方案 B。**

- `capabilities/leveler-memory`：保留为通用 Memory Engine；通过 `REFACTOR/EXTRACT` 暴露可复用的租约/操作日志、可参数化布局的 Capture 队列、索引分块/FTS、tombstone/GC、路径安全/原子写原语、有界清单渲染。继续无内部依赖（或仅在本仓库规则允许时依赖 `leveler-core` 的通用基础；R1 实测确认，优先零内部依赖）。
- 新增 `capabilities/leveler-mindspace`：拥有 MKP V1 领域模型、Space/Vault/Node/Relation/Source/Revision/Proposal/AccessPolicy、Vault 对账与文件监听、Knowledge Commit Authority、附件/文档解析、图谱查询、维护与健康检查。它**依赖** `leveler-memory`，不反向。
- `products/codeleveler/leveler-app`：组合根，拥有 MindSpace runtime 编排（模型调用、worker、调度、配置）、旧新后端唯一路由、UI/CLI 投影。模型调用保持在 app 层，不把 Provider/Model 类型塞入 capability。
- `products/codeleveler/leveler-client-protocol`：新增 MindSpace 客户端 wire DTO/命令/事件；TUI/Desktop/CLI 只发送 typed commands 并投影结果，不内置 Proposal 状态机，不直接打开存储。
- 通用 Runtime（`runtime/`）与 Coding Domain 工具（`leveler-agent`、`leveler-tools`）不依赖 `leveler-mindspace`；仅在 `leveler-tools` 保留窄的访问策略接口，并由 app 注入当前后端。

### 为什么不选 A / C

- **不选 A**：会把 Obsidian 兼容、Vault 身份、Proposal 审批、附件解析、ACL、多租户预留压入一个已经被 Runtime 可选消费者直接依赖的通用记忆 crate；会放大 legacy 回归面，并让不需要知识域的消费者承担领域依赖。R0 已确认 legacy 仍有大量自有语义（`TopicOperation`、manifest、workspace topics），直接原地生长会让两种知识模型共用一套接口而无法审计职责。
- **不选 C**：当前只有 legacy Memory 与 MindSpace 两个内存内消费者，且两者都同进程、同语言、同 crate 分发。再抽 `leveler-memory-core` 契约 crate 只会增加类型转换与版本维护，没有第二个独立后端/语言消费者来证明抽象必要。若未来云端需要独立服务，再在 `leveler-mindspace` 的存储适配器层做依赖倒置（见 `future-cloud-contract.md`），不提前建仓/建 crate。

## 3. 模块依赖图

```mermaid
flowchart TB
  subgraph UI["客户端（只投影/发命令）"]
    TUI["leveler-tui"]
    DESK["Desktop renderer / preload"]
    CLI["leveler-cli"]
    SRV["leveler-server (HTTP/SSE)"]
  end

  subgraph Product["Product Host（组合根）"]
    APP["leveler-app\nMemoryRuntime + MindSpaceRuntime\n后端唯一路由 / worker / 调度 / 投影"]
    BRIDGE["desktop_bridge (typed allowlist)"]
    PROTOC["leveler-client-protocol\nUiMemory* / UiMindspace*"]
  end

  subgraph Domain["Coding Domain（无 MindSpace 依赖）"]
    AGENT["leveler-agent\nexecutor prompt segment"]
    TOOLS["leveler-tools\nmemory_access 窄接口"]
  end

  subgraph Caps["可选能力"]
    MEM["leveler-memory\nCapture·Dream 生命周期原语·Lease·Revision Fence\nIndex/Chunker·AccessPolicy·Maintenance·Tombstone"]
    MSP["leveler-mindspace (NEW)\nMKP V1·Space/Vault Registry·Reconcile/Watch\nRevision Store·Proposal State Machine\nKnowledgeCommitAuthority·Source/Attachment·Graph·ACL"]
  end

  subgraph Base["通用基础"]
    CORE["leveler-core / leveler-storage / leveler-model"]
  end

  TUI --> PROTOC
  DESK --> BRIDGE --> APP
  CLI --> APP
  SRV --> APP
  TUI --> PROTOC --> APP
  APP --> MSP
  APP --> MEM
  APP --> AGENT
  APP --> PROTOC
  APP --> CORE
  TOOLS --> MEM
  APP -. 注入当前后端策略 .-> TOOLS
  MSP --> MEM
  MEM -. 不依赖 .-> MSP
  AGENT -. 不依赖 .-> MSP
```

约束：

- `leveler-mindspace` 不依赖产品、Desktop、`leveler-app`、`leveler-agent`、`leveler-tools`、`leveler-coding-*`。
- `leveler-memory` 不依赖 `leveler-mindspace`；共享原语由 `leveler-memory` 提供。
- R1 优先让 `leveler-mindspace` 仅依赖 `leveler-memory` 与基础库；若确需 `leveler-core` 的脱敏/时间能力，须在 R1 评审后以最小 `allowed_internal` 添加并在依赖证据中说明，不预先假定。
- `runtime/` 核心不依赖任何 MindSpace crate；Coding Agent Loop 不知道 MindSpace 存在，只通过 app 注入的 prompt segment/tool/resource 工作。
- `leveler-client-protocol` 不依赖 `leveler-mindspace` 的内部类型（由 app 映射），保持 wire 契约独立。若后续希望复用序列化结构，可在 R1 评审后让 protocol 依赖 capability 的公开 DTO，但不得反向。
- Desktop 仅通过现有本地 runtime 协议接入，不内置独立知识引擎。

## 4. 单一权威（Single Authority）冻结表

| 事实/机制 | 唯一权威 | 说明 |
| --- | --- | --- |
| Capture 调度与队列 | `leveler-memory` 共享 Capture 引擎（经 `ScopeLayout`/`scope_key` 适配 MindSpace Space） | 唯一入队/游标/租约/恢复/编排代码；app 只决定何时调用 |
| Dream 任务生命周期 | `leveler-memory` 抽取的 `ScopeLease` + `OperationJournal` | 唯一 lease owner/generation/liveness/durable plan/恢复/fencing；legacy Dream 直接提交 topic，MindSpace Dream 生成 Proposal |
| 审批状态机 | `leveler-mindspace` `ProposalStore` | 客户端、TUI、Desktop、模型均无第二套状态机；只投影/提交 typed 决策 |
| 正式知识提交 | `leveler-mindspace::KnowledgeCommitAuthority` | 唯一修改受管 Vault 的代码路径；模型/file tool 不可绕过；用户直接编辑经对账生成 Revision |
| 正式知识内容真源 | Vault Markdown + 附件 | 不把 SQLite 索引/缓存当内容真源 |
| 身份/版本/审批/遗忘真源 | `state.sqlite`（+ `revisions/` 内容块） | 不可用索引重建替代；备份必需 |
| 检索/图谱投影 | `index.sqlite` | 可完全重建；派生于 Vault + state |
| 类型化关系真源 | Node frontmatter `mkp_relations` | 稳定 target node_id；索引是单向投影 |
| Wikilink 真源 | Markdown 正文 | 只派生无类型链接；不回写正文/不生成 typed relation |
| 遗忘权威 | `state.sqlite` tombstone/suppression + 清理流程 | 所有读者（索引/图谱/注入/捕获/提案）共同检查 |
| 旧 Memory 状态 | `~/.leveler/memory/` 原目录与既有 crate | MindSpace 不读写、不迁移、不双写 |

## 5. 主要读写调用链

### 5.1 Turn 结束 Capture（复用）

```text
Turn settles
  → app::memory_after_turn / mindspace_after_turn（由唯一后端路由选择其一）
  → 持久化 turn 准入决定（sessions.db）
  → CaptureStore.enqueue(space_scope, range)
  → worker claim（共享 Lease 协议）
  → transcript 压缩（leveler-memory::capture_transcript）
  → 模型强制工具 record_memory_observations（app 调用 Provider）
  → parse_model_outcome（版本化 schema）
  → commit observation（不可变 MKP Observation 记录 + outcome + cursor + revision fence）
  → 收敛 Space 的索引/清单投影
```

### 5.2 Dream → Proposal → Commit

```text
触发（Task/Goal 结束、约 3 分钟空闲、手动、重启补偿）
  → 检查 rollout/space 状态 → 同一 ScopeLease claim（generation）
  → claim pending Observations（+ 当前 Node 摘要/相关 Graph 邻域，有界）
  → 模型强制工具输出结构化 Proposal 草案（非自由文本控制流）
  → ProposalStore 校验：证据属于 claim、目标 node/base revision 存在、
     路径/类型/ACL 合法、重复拒绝指纹、风险分级
  → 低风险：policy 自动记录 approved（审计主体=policy），进入提交
     高风险：状态 pending，等待用户审核（非模态）
  → KnowledgeCommitAuthority.commit(proposal)：
      获取 scope commit lease（与 Dream/reconcile/写操作同域串行）
      校验 base hash（CAS）
      写 intent → 原子 exchange 文件（冲突则回滚用户字节）
      → 写 revision 元数据/对象 → 更新 Node/Relation/Source 投影
      → 更新 index.sqlite → 生成必要首页/列表（若受管）
      → proposal applied，归档 observation，释放 lease
  → 崩溃时：open/reconcile 读取 intent + vault 实际 hash 决定 roll-forward / 回滚 / conflicted
```

### 5.3 人工直接编辑（Obsidian）

```text
Obsidian 写磁盘
  → watcher 事件（debounce）/ 周期/启动全量 reconcile
  → 读取文件 bytes + BLAKE3 + 解析 frontmatter
  → 已知 path/node_id：hash 变化 → 记录 external Revision（author=user/external）
       更新 node 当前 revision、关系/来源投影、index（重建对应 chunk）
  → 无 frontmatter 的新文件：低风险采用，分配 node_id（CAS 增加最小 frontmatter）
       若写入竞争/不可写 → 标记 pending_adopt，不阻塞、不覆盖
  → 冗余 node_id → 身份冲突，不改任何文件，出健康报告
  → 删除/移动 → 按 node_id 识别 move/rename；纯删除标记 deleted_external 并保留 revision
```

### 5.4 用户审核与直接修改

```text
Desktop「知识空间」/ TUI /memory
  → QueryMindspace / ListMindspaceProposals / ReadMindspaceProposal (typed commands)
  → Runtime 投影 state.sqlite（无客户端状态机）
  → DecideMindspaceProposal(proposal_id, expected_hash, approve|reject|defer)
  → ProposalStore 原子状态迁移 → approved 时进入 Commit Authority
  → MindspaceActionFinished / MindspaceProposalUpdated 事件
用户直接创建/编辑（Desktop 编辑或 Obsidian）
  → 以 user principal 直接记录 Revision；无需 Proposal 审批
  → 仍经 Commit Authority 写入（Desktop）/ 经 Reconcile 采纳（Obsidian）
```

## 6. 生命周期图

### 6.1 Capture 状态（沿用并保持）

```mermaid
stateDiagram-v2
  [*] --> pending: enqueue(range)
  pending --> running: claim(lease owner=proc, attempt+1)
  running --> completed: commit(outcome, files, cursor, revision)
  running --> failed: fail_retryable / release_cancelled
  running --> failed_terminal: fail_terminal(attempt budget exhausted)
  failed --> running: reclain after lease/next trigger
  failed_terminal --> [*]
  completed --> [*]
  pending --> [*]: skip range (ineligible)
```

### 6.2 Dream 运行（共享操作生命周期）

```mermaid
stateDiagram-v2
  [*] --> claimed: Lease claim + snapshot
  claimed --> planned: durable plan persisted (hash)
  planned --> applying: resume/apply topics/Proposal
  applying --> archived: observations archived (idempotent)
  archived --> completed: index/manifest converge + release
  claimed --> failed: fail retryable
  planned --> failed: interrupt
  failed --> claimed: reclaimed (lease expiry/dead owner)
  completed --> [*]
```

MindSpace 中 `planned` 归档阶段生成/更新 Proposal；正式 Vault 写入只由 `KnowledgeCommitAuthority` 在 approval 后执行，Dream `completed` 不等于知识已应用（Proposal 可 pending）。

### 6.3 Proposal 状态

```mermaid
stateDiagram-v2
  [*] --> pending
  pending --> approved: user approve / low-risk policy auto-approve
  pending --> rejected: user reject(reason)
  pending --> deferred: user defer
  pending --> superseded: newer proposal for same target
  pending --> conflicted: base precheck failed
  deferred --> pending: explicit resume / new evidence trigger
  deferred --> rejected: user reject
  deferred --> superseded: newer proposal
  approved --> applied: Commit Authority verified + written
  approved --> conflicted: CAS/base mismatch at commit
  approved --> approved: retryable commit failure (attempt++, audit)
  rejected --> [*]: suppression fingerprint recorded
  applied --> [*]
  conflicted --> [*]
  superseded --> [*]
```

## 7. 配置与可选性

- 新增 `[mindspace]` 配置段（R1 默认 `enabled = false`），拥有 `enabled`、`vault_path`（默认 `~/Documents/MindSpace`）、`state_path`（默认 `~/.leveler/mindspace`）、调度参数、索引预算等；不复用 legacy `[memory]` 字段语义。
- 启用后端由 `leveler-app` 的 `KnowledgeBackendRouter` 决定（per workspace 配置/状态）：`legacy_memory` | `mindspace` | `disabled`。同一 workspace/session 同时刻只有 **一个** 注入与 Capture 后端；禁止双写/重复注入。
- `leveler-mindspace` 不进入 Runtime 的必需依赖闭包；独立消费者（`consumers/`）不因 MindSpace 增加构建依赖。
- R1 不改变 legacy `[memory]` 默认 Active 行为。

## 8. 架构不变量（可测试）

1. 任何对受管 Vault 文件的写入都经过 `KnowledgeCommitAuthority`，且伴随 intent + Revision；模型工具不能直接写受管 Node（只读或生成 Proposal）。
2. 任何 Vault 写入成功后，`state.sqlite` 的 `nodes` 当前 revision 与文件字节 hash 一致（崩溃后由 intent 恢复收敛）。不一致属于可观测故障，不允许静默。
3. 任一 Scope 在任一时刻最多一个 Dream/Commit/Reconcile 写 lease 持有者；fencing generation 单调递增，过期 holder 的所有写事务必须被拒绝。
4. 同一 Node ID 不得同时对应两个 Vault 路径；冲突时不自动改名/合并，记录 conflict。
5. 被遗忘（tombstone）的 Node/路径/内容指纹不得被捕获、Dream、提案、索引、注入、client browse 再暴露或自动重建。
6. Vault 中 Markdown/附件可脱离状态库可读；索引库丢失可完整重建；状态库丢失可从 frontmatter 恢复身份但须显式报告丢失历史/提案。
7. `MEMORY.md`/MindSpace brief 永远有字节/条目上限，不把整个 Vault 注入 prompt；单次 turn 内注入文本字节稳定。
8. 所有跨 Space 引用/查询都按 `space_id` + ACL 过滤；无默认跨 Space 泄漏。
9. 通用 Runtime / Coding Domain 编译依赖闭包不包含 `leveler-mindspace`；`./dev arch` 必须证明。
10. 旧 `~/.leveler/memory/` 不被 MindSpace 写入；切换/回滚不破坏旧数据。

## 9. 被否决/暂缓的设计

- **直接原地改 `leveler-memory` 为完整 MindSpace（A）**：职责污染、回归面过大、其他消费者被拖入领域语义。
- **新建第三个通用契约 crate（C）**：无当前第二后端；YAGNI；增加版本与适配负担。
- **Proposal 放在 Runtime 审批系统**：Runtime 审批针对 Tool/Effect 执行权限，不是知识提案审批；混用会把模型/客户端状态带入知识状态机。Proposal 归 MindSpace，Runtime 只转发 typed 命令。
- **模型直接编辑 Vault + 事后审计**：无法防止覆盖用户内容、无法强制审批/版本；违反“唯一知识提交 Authority”。
- **把 Obsidian Wikilink 与 typed relations 双向同步**：会产生循环写入与冲突；冻结为单向派生。
- **把 SQLite 放进同步盘或用本地锁当分布式锁**：数据损坏/并发错误；见 `storage-consistency.md` 与 `future-cloud-contract.md`。
- **为两人以上预埋 PostgreSQL/Redis/Kafka 代码**：R0 只保留接口与字段边界，不在 R1 引入非必要依赖。

## 10. 对 `./dev arch` 的影响（R1 前置）

R1 新增 `leveler-mindspace` 后必须：

- 在 `.leveler/architecture-boundaries.json` 的 `package_paths` 加入 `leveler-mindspace: capabilities/leveler-mindspace`；
- 为 `leveler-mindspace` 声明 `allowed_internal = ["leveler-memory", "leveler-core"]`（实际最小集合；若可保持零 `leveler-core` 依赖则仅 `leveler-memory`，并在 R1 实测确认）；
- 确认没有任何 `runtime/*` 或 domain crate 的依赖闭包包含 `leveler-mindspace`；
- 同步更新 `docs/ARCHITECTURE.md` / `docs/ARCHITECTURE.zh-CN.md` 的目录归属（若 R1 进入主线）。
