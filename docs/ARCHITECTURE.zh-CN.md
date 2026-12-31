# 通用 Agent Runtime 架构

[English](ARCHITECTURE.md) · [文档索引](README.zh-CN.md)

本文档是 CodeLeveler 所基于的通用 Agent Runtime 的受版本控制架构契约。它记录架构决策（ADR-0001）、分层职责、允许的依赖方向、目录归属，以及源码/构建/分发策略。可执行门禁位于 `.leveler/architecture-boundaries.json` 与 `./dev arch`；规范性贡献者规则位于 [AGENTS.md](../AGENTS.md)。

## 状态与范围

- **决策：** ADR-0001 — CodeLeveler 是基于通用、领域无关 Agent Runtime 建设的生产级 Coding Agent；CodeLeveler 是消费者，不是 Runtime 的领域边界。
- 生产依赖规则见 [架构门禁](../.leveler/architecture-boundaries.json)。独立消费必须同时验证最小源码构建和运行时行为。

- `leveler-context` 接收领域提供的摘要指令。默认折叠不解释工具参数中的路径。CodeLeveler 用 `leveler-coding-context` 选择首次或增量摘要指令，并通过 `ContextSummarizer::references` 提供会话恢复时的文件引用。无摘要时仍按原有窗口与失败契约处理。

R1 审计发现与剩余耦合台账见 `docs/dev/general-agent-runtime-r1/` 与 `docs/dev/general-agent-runtime-r2/remaining-coupling-register.md`。

## 分层与依赖方向

```text
Product Host
    ↓
Domain Harness / Domain Extensions
    ↓
Runtime Public Contracts
    ↓
Generic Agent Runtime
    ↓
Pluggable Infrastructure

Optional Capabilities：由产品或领域通过公开契约按需注册，不作为 Generic Runtime 的必选前提。
```

| 层 | 职责 | 禁止 |
| --- | --- | --- |
| Product Host | 组合根、配置与默认值、账户/资源连接、生命周期、UI/CLI/Desktop、进程宿主、打包发布、产品数据命名空间 | 把产品语义推入 Runtime 契约；复制 Runtime 状态机 |
| Domain Harness / Extensions | 领域指令、上下文选择/摘要策略、工作流、资源 Authority、工具注册、完成/评估策略、领域证据与恢复 | 要求 Runtime 理解领域；把 Coding 假设写入通用契约 |
| Runtime Public Contracts | 类型化状态、端口/trait、事件/协议 envelope、权限/审批契约、扩展点、错误与恢复契约 | 依赖具体领域或产品；模型自由文本控制流 |
| Generic Agent Runtime | Agent Loop、请求生命周期、机械任务/回合状态、Context 机制、工具执行/准入机制、权限表达、事件、持久化/恢复、可观测性 | 假设 Git、Coding Workspace、编程工具、Coding 提示词或 Coding 交付语义；硬编码供应商 |
| Optional Capabilities / Infrastructure | 共享 Model Catalog、Provider/存储/平台适配器、MCP、Browser、Computer Use、可选 Memory/Scheduler、OS Helper | 成为核心的必要前提；依赖产品 App/UI |
| Development / Evaluation | 测试实验室、构建工具、基准、领域评估套件 | 成为 Runtime 消费者的生产依赖 |

### 允许与禁止的依赖方向

- Generic Runtime crate 只能依赖通用契约与可插拔基础设施，**不得**触达 Product Host（`leveler-app`、`leveler-cli`、`leveler-tui`、`leveler-runtime-host`、`leveler-server`、`leveler-update`）、Coding/Domain（`leveler-agent`、`leveler-coding-workflow`、`leveler-project`、`leveler-vcs`、`leveler-lsp`、`leveler-definition-trust`、`leveler-foreign-session`、`leveler-coding-context`、`leveler-skills`、`leveler-tools`、`leveler-execution`）或 Evaluation crate。
- Optional Capability（如共享 Model Catalog）可以依赖通用 Runtime/Infrastructure crate，**不得**依赖 Product Host 或 Domain crate。
- Domain crate 可以依赖通用契约和其他 Domain crate，但不得被通用 crate 引入。
- Product Host 可以组合 Runtime、Optional Capability 与 Domain crate；下层绝不得反向依赖。
- 产品宿主、调度和本地传输的依赖由各自的允许列表限定。关闭的通用依赖禁止重新引入。

### Authority 与机制分离

- Runtime 提供机制；Domain 提供类型化策略、资源 Authority、工具、领域指令与完成语义；Product Host 提供组合、配置、部署与用户交互。
- 领域拥有自己的 Goal/Plan/Requirement/Verification/Review 词汇。通用生命周期只承载机械 Session/Task/Turn 状态与终态类别，不解释“测试通过”“Git 干净”或“代码交付完成”。
- 模型自由文本绝不驱动生命周期、调度、重试、停止、完成或副作用决策。控制决策只用类型化协议、状态、事件、执行结果、证据与安全边界。
- 一个持久事实一个权威源；兼容层只转发或明确转换，不实现第二套状态机。

### 会话持久化与恢复

独立消费者通过 `leveler-engine-core::PersistentEngine::open` 使用自己的状态目录和 `runtime.sqlite`。不需要工作区、产品配置或 Goal 表。每次执行持有 OS 文件锁，恢复使用同一目录的运行时身份、boot 存活证明和单调 epoch。重启后调用 `recover` 结算中断，读取 `history` 和 `events` 后由领域决定下一步。恢复不会自动重放模型或工具调用。

`leveler-coding-engine` 保留 `leveler_engine` 库名、既有客户端事件和 `sessions.db`。它与独立运行时共用输入 WAL、所有权、请求计量、终态事务和恢复判定。通用事件沿用持久行的 ID 与序号，机械事件严格解码，领域数据按命名空间和版本保留。共享写入器位于 `leveler-runtime-storage`。产品库在原连接上应用独立的迁移目录，保留历史表。升级前停写并备份数据库和 WAL，回退时还原同一份一致快照。旧二进制可能拒绝新迁移。

### 组装与宿主

在 [独立消费者](../consumers/sales-agent/README.md) 中，`RuntimeBuilder::new(state_dir).build(agent, mode)` 接收带有 Provider 配置的 Agent。凭据由消费者提供，工具由 `RuntimeDomain` 解析，完成策略读取实际执行证据。各产品使用独立的私有目录、凭据与资源授权。CodeLeveler 通过同一 Builder 持有进程身份和启动租约，Coding 适配器保留产品的事件、上下文和完成判断。

`RuntimeHost` 既可在进程内使用，也可通过 Unix 本地 IPC 访问。协议 v1 校验 UID、产品凭据及版本，支持带序号的事件重连。控制命令绑定 ID 和指纹，响应丢失只允许按原 ID 查询或重投。未知副作用或已确认但缺失对话结果的动作都需要先核对。独立库把结果行与操作记录的关联放在同一事务中。单次审批不产生常设授权。产品原有的本地传输协议继续独立演进。

按需使用 `MemoryStorage::for_namespace`、`leveler_extensions::load_approved` 和 `leveler_triggers::claim_due`。前者按业务身份隔离全局和局部记忆。过程包按引用文件一同校验，工具权限单独授予。触发器由消费者提供 SQLite 表和动作结算，过期租约收敛为未知且不重试，最小表契约见该包测试。

### Agent 能力一致性（Agent Capability Parity）

普通 Agent 与 Bot 必须共享同一套基础执行、模型调用、能力发现、工具注册、Skills、MCP、权限、审批、上下文管理、记忆、会话、恢复和客户端交互机制。Bot 通过领域组合扩展持久身份、SOUL、独立职责、长期任务、后台生命周期、持久 Worker、自动化和团队协作；Bot 配置只保留模型、可选默认项目与三档权限模式，不复用独立工具、Skills、MCP 或知识目录白名单。

新增通用 Agent 能力默认同时适用于普通 Agent 与 Bot，不需要重复进行 Bot 专属注册、授权配置或产品适配。任何能力或行为差异必须具备明确的领域语义、执行上下文、生命周期或安全依据，并具有对应文档与回归测试；唯有任务/Worker 固定目标、Worker 编排能力排除、只读 Worker、Group 委派、Automation 授权、无人值守与项目/沙箱边界等真实安全约束可以构成合法差异。禁止维护重复能力清单、平行执行路径、独立配置体系或无依据的 Bot 专属限制。同等执行条件下，普通 Agent 与 Bot 的通用能力、权限准入和用户可见执行语义保持一致。

实现约束：领域组合可以注入身份、SOUL、职责、领域工具与执行约束，但不得整体替换或跳过公共执行路径；新增 Bot 专属分支前必须分别判断其属于 General Agent Capability、Bot Domain Capability、Execution Context Restriction、Security Restriction 或 Product-Specific Interaction，并说明为何不能复用既有机制。行为一致性由正式回归测试与 `./dev arch` 共同维护。

### Memory 与 MindSpace 权威（Markdown First）

MindSpace 是唯一的长期记忆与知识管理系统，Vault Markdown（默认 `~/Documents/leveler-mindspace/`，含 `06-Memory/`）是所有长期记忆和知识的唯一持久化事实来源。`leveler-memory` 保留为 MindSpace 的提取、分类、更新、召回、合并、纠正、遗忘、生命周期与后台增量整理能力。SQLite 只保存可重建索引、文件指纹、增量水位、任务/协调与版本状态、最小删除保护和既有授权元数据；删除可重建索引后，仅凭 Markdown 必须恢复有效记忆与知识。

作用域通过稳定目录表达：Global、Project、Bot、Bot × Project；路径与可信身份/项目上下文决定作用域，Frontmatter/链接/附件/外部内容不能授予身份或权限。受控检索、召回、列表与文件工具读取先按身份/作用域过滤；跨项目/跨 Bot 不能通过正文、标题、摘要、图谱或缓存泄露。普通文件系统权限与应用 Memory ACL 的差异必须披露。

显式记住立即写入 Markdown 并生效，无需知识文档审批；纠正使用取代语义，旧事实成为历史且不作为当前事实注入；推断保留 Draft/Claimed 直到确认；遗忘覆盖 Vault、索引、缓存、待执行 Capture/Dream，被遗忘内容不得被自动流程或历史会话复活，同时不删除独立知识笔记、原始会话或外部备份。自动学习使用唯一持久队列：25s 静默窗口或 60s 最大延迟合并（固定回合数不触发模型调用）；显式记忆工具已处理的回合不重复提取；孤立且无工具调用的单回合延迟到下一回合，不产生空闲模型请求；不按关键词/语言/长度丢弃候选。Dream 基于持久游标增量整理自动学习笔记，用户手写内容不被覆盖；无新内容不调用模型；复用既有 Scheduler；多 Host 通过持久化租约互斥；所有后台调用进入统一 Usage Ledger。核心用户记忆进入稳定前缀，自动捕获/推断内容进入请求尾的统一召回摘要；Compaction 不替代长期记忆。

Bot 与普通 Agent 共用同一 Memory Engine、MindSpace、工具、检索、自动学习与上下文路径，仅按身份/工作区/权限模式收窄。通用 Runtime 与 Coding Domain 不依赖 MindSpace；产品 Host 负责组合。旧 `~/.leveler/memory` 仅通过显式 `leveler memory migrate --preview/--apply/--rollback` 迁移，原文件不动，幂等且可回滚。`capabilities/leveler-mindspace` 仍只依赖 `leveler-memory` 共享原语，不依赖 Runtime/产品。


### 语义架构（Semantic Intelligence · Deterministic Execution）

整个 CodeLeveler 仓库遵循开放式语义理解与确定性执行的职责分离，并适用于当前及未来所有业务领域：**模型负责理解，程序负责可靠执行，Host/Runtime/Domain 负责可信权威**。

模型负责开放式语义理解、意图识别、规划、事实价值/语义等价/冲突/知识价值判断与工具选择；程序负责结构化契约、可信身份、权限、安全、状态、持久化、调度、验证、幂等、资源控制、可恢复执行与可信事实。禁止以不断增长的关键词、自然语言正则、固定语义句型、多语言词典、条件分支、模型专用业务逻辑或配置/Prompt 关键词表替代模型理解；新语言或新表达不应要求修改生产业务源码。仅凭文本相似度不得执行事实覆盖、删除或合并；相似度只用于候选检索，语义关系由模型以结构化操作表达，Host 校验身份、作用域、版本与权限后执行。授权与拒绝（含已接管凭据的使用范围、项目清理安全性）只能来自结构化声明、宿主写入的标记或明确确认，不得从自然语言消息的关键词表或否定词表推导。优先复用现有主 Agent 推理、工具调用、Capture 提取与 Dream 整理，不得为每条消息新增固定分类模型请求或独立语义路由 Agent。

合法的确定性规则必须保留：协议解析、显式命令、Schema/类型校验、权限与审批、凭据/安全检测、路径安全、Markdown/Frontmatter 解析、标准日期/数值运算、摘要、稳定 ID、事务/CAS/锁/租约、资源上限、调度、Provider 协议适配、结构化错误、执行证据与可证明的完全重复操作。模型自然语言声明不能成为权限、审批、持久化成功或任务完成的权威。判断标准：若换一种表达或语言就需修改生产源码才能理解相同意图，即存在架构问题。代理与客户端只投影结构化领域状态，不得解析自然语言结果推断业务状态。

### 工具准入与执行证据

独立消费者为每个 ActiveTurn 绑定 `SecureToolHost`、可信 `ToolAuthority` 和审批端口。实现示例见 [Sales](../consumers/sales-agent/tests/real_secure_sales.rs)。宿主只注册可信实现，模型描述和第三方元数据没有授权能力。资源协议 v1 由 authority 解析规范身份、操作、读写范围与版本，只有可自动放行的读取可标为 Read。审批后重新解析资源和工具定义，实际访问时由 authority 核对版本。Full 跳过审批，Assisted 询问写操作，RequestApproval 逐次询问。Coding 保留原有 Permission V2、MCP、只读角色和 sandbox，在准入后锁定工具注册实例。

两个入口共用 `OperationScope`。会话内稳定的 command ID 绑定调用、主体、授权来源、所有者代次、参数和资源指纹。常规模型调用按轮次区分重复 ID。需要跨重启去重的业务应传入稳定的 command ID。准备记录先于通用审批，派发时间记录授权被消费的时刻。执行成功不证明业务生效。只有权威证据能确认生效，未知结果需外部核验，不能自动重发。用户命令回执与 Goal 证据仍各自负责原有事实。

## 目录归属

子目录省略共享前缀 `leveler-`。目录 `domains/coding/leveler-engine` 对应包 `leveler-coding-engine` 和库 `leveler_engine`。CLI 在运行时使用 `leveler-eval` 做失败归因，因此该包归 Coding。`leveler-coding-core` 为 Coding 和产品层提供构建身份、主目录、Git 辅助函数和任务标识。通用基础类型仍由 `leveler-core` 提供。

| 目录 | 子目录 | 职责 |
| --- | --- | --- |
| `runtime/` | core, lifecycle, model, agent-core, engine-core, context, runtime-storage, protocol, provider | 通用执行、模型适配、存储和宿主协议 |
| `capabilities/` | extensions, triggers, memory, mindspace, model-catalog, browser, cua, media, win-confine, linux-confine, win-local-ipc | 可选能力和平台设施 |
| `domains/coding/` | coding-context, coding-workflow, coding-grants, agent, engine, tools, execution, project, definition-trust, skills, lsp, vcs, foreign-session, storage, coding-core, native, os-helper, eval | Coding 适配、权限、产品数据兼容及专用宿主能力 |
| `products/codeleveler/` | app, cli, client-protocol, runtime-host, server, tui, update, schedule, local-transport | 产品组合、客户端协议、Server Mode HTTP/SSE 宿主、调度和本地传输 |
| `products/leveler-computer-use/` | leveler-computer-use | 本地 CLI 和 stdio MCP 入口。复用可选原生能力和固定版本的 Driver SDK，独立构建，也随 CLI 与 Desktop 分发。无 Runtime 依赖 |
| `products/codeleveler/` | desktop | 桌面客户端 |
| `products/codeleveler/packages/` | conversation-presentation | 桌面端使用的会话展示规则，与 TUI 共用测试样例 |
| `tools/` | test-support, xtask | 开发与测试 |
| `consumers/` | sales-agent, generic-lifecycle | 独立消费验证 |

`capabilities/leveler-mindspace` 是可选的 MindSpace 知识底座（MKP V1 对象、Obsidian 兼容 Vault 对账与一致性、Revision/Proposal/Forget、CJK 检索与图谱投影），只依赖 `leveler-memory` 的共享原语；通用 Runtime 与 Coding Domain 不依赖它。产品 CLI 通过显式的 `leveler mindspace` 诊断入口使用同一存储与提交 Authority。MindSpace 默认启用：未配置 `[mindspace]` 时首次真实记忆写入会初始化默认 Space（`~/Documents/leveler-mindspace`，state 在 Leveler home 下）；显式 `enabled = true` 但无有效绑定时 fail closed，`enabled = false` 保持记忆关闭；只读状态查询不初始化任何内容（见 Memory 与 MindSpace 权威）。

通用宿主协议和驱动位于 `runtime/leveler-engine-core`。独立进程示例由 `consumers/sales-agent` 编译，按领域注入工具和配置。产品进程 `leveler-runtime-host` 负责 CodeLeveler 客户端协议。`products/codeleveler/leveler-server` 是 Server Mode 的产品 Host 层：在现有 `Application`、`InProcessRuntimeClient`、`prepare_daemon`、本地 Unix socket 所有权与客户端协议之上提供独立的 HTTP REST + SSE 适配、Bearer 作用域认证、命令 allowlist 与部署策略、home 独占锁和 drain-first 生命周期；不复制 Runtime/Agent Loop/状态机，不依赖集群控制面、Worker Registry 或外部数据库。契约见 [Server Mode](SERVER_MODE.zh-CN.md)。使用 [独立构建步骤](../consumers/sales-agent/README.md) 在仓库外验证版本、锁文件和最小源码。向其他项目提供源码时保留 workspace 继承及包间相对路径。公开注册表发布需要先发布兼容的内部依赖。

Computer Use 保持单一权威引擎：固定版本、受控 vendor 的 Cua Driver SDK。`capabilities/leveler-cua` 只拥有 Leveler 的类型化契约（元素引用、`capture_id`、准入、结果如实性），`products/leveler-computer-use` 只拥有独立 CLI/stdio 宿主；二者都不得重复实现引擎已有的平台观察、输入、截图和窗口操作。独立 CLI / MCP 与 CodeLeveler 模型工具共用同一引擎实现，通用 Runtime 不依赖 Computer Use crate。

Browser 自动化的候选、Profile、实例、会话与 Tab/Ref 归属由 `leveler-browser` 能力拥有，不进入通用 Runtime。能力层负责执行所有权（默认每个 Agent/Browser 会话作用域拥有独立临时实例与 Profile；持久环境通过真实 OS Profile 锁保证独占）以及结构化的副作用结果语义。产品 Host 拥有 Profile 配置（`<home>/browser/profiles.toml`）、Desktop/CLI 管理与 HTTP 投影；Host 需要释放子 Agent 浏览器作用域时提供类型化清理回调，而不把 Browser 类型引入 Runtime 或 Agent crate。不新增常驻 Browser 服务，未知外部页面副作用不会自动重放。

macOS 安装了独立的 Leveler Companion.app 时，CodeLeveler 宿主通过继承的私有 stdio 连接启动其 Driver worker。AppKit 在 worker 的主线程渲染光标并呈现会话控制；类型化观察、动作引用与任务准入仍由调用方持有。断开或终止 worker 后，下一次观察才会建立新的 Driver，未知外部效果不会重放。

`configs/` 继续作为仓库本地配置包位置（开发者按仓库覆盖 `configs/{providers,models}`）。随产品发布的正式模型/Provider 预设现在与其所有者一起位于 `capabilities/leveler-model-catalog/assets/{models,providers}` 并从那里内嵌。`configs/example.yaml` 保留为参考文档。

## 源码组织、依赖分发与部署形态

三者是独立决策（R1 `distribution-and-versioning.md`）：

1. **源码组织：** 继续同一 Rust workspace，建立硬依赖边界与真实独立消费者。在出现真实第二消费者、公共契约稳定、独立 CI 与版本策略之前，不拆仓库、不发布公共 crate。共享源码保持单一事实来源，不为产品集成复制或 Fork Runtime 代码。
2. **依赖分发：** 长期在同一实现下支持两种复用形态：
   - **Rust Library：** 消费者通过 Cargo 依赖版本化 Runtime crate 并编译/链接；产品构建可按需复用兼容 Cargo 缓存。更新静态链接 Runtime 后相应产品必须重新构建发布。最终用户无需安装 Rust 或 CodeLeveler。公开契约与内部实现分开，逐步建立兼容与版本策略。
   - **Runtime Host：** 由同一 Runtime 库构建的独立进程及类型化协议。产品可随安装包分发 Host；兼容协议下 UI/Host 可分别升级。不得成为第二份 Runtime 实现，产品默认不共享同一进程或数据库。
3. **部署：** CodeLeveler 保持独立构建、安装与发布。其 Product Host 继续组装 Coding Domain 与 Runtime；用户安装方式在本轮不变。不引入稳定动态 ABI、共享系统服务或跨仓发布流程来替代正常 Cargo 编译。

### 嵌入与 Host 支持

- Rust Library 嵌入与独立 Host 共用同一权威 Runtime 实现和公开契约。
- 外部消费者不得依赖完整 CodeLeveler 安装、CLI/TUI/Desktop 二进制、`~/.leveler` 数据或产品数据库；它们提供自己的 Domain Harness、工具、资源 Authority、策略、持久化后端/home 与数据命名空间。
- 架构门禁检查生产依赖闭包（直接、传递、build 与 feature 激活边；dev 依赖不计入生产闭包，但按配置检查源码/测试依赖），并检查公开 API 禁止的领域符号/模块和逃出 crate 的编译期资产。
- 独立性由语义归属、依赖闭包、可选 feature 组合、独立构建与独立执行证明，不由目录名证明。

## 构建、版本与兼容原则

- 工具链由 `rust-toolchain.toml` 锁定（当前 1.90.0）；独立 Consumer fixture 明确记录工具链与 lockfile 差异，正式验证须使用仓库工具链。
- 通用 crate 禁止仓库相对编译期资产（逃出 crate 的 `include_str!`/`include_bytes!`）；测试明确区分测试快照/fixture 与正式目录资产。
- 持久化 wire 值、SQLite schema 与事件 payload 保持兼容：legacy alias 解码为规范值，未知持久值 fail closed，已发布迁移永不重写。兼容层只转发或显式转换，单一状态机。
- Mock/scripted 模型限测试与明确标记的本地调试；生产就绪必须由真实 Provider 与真实产品证据证明。
- 架构改动由 `./dev arch` 检查；标准本地门禁文件（`docs/ARCHITECTURE*.md`、AGENTS.md、门禁配置与 ratchet）与代码一起更新。

### 执行效率契约

效率以端到端衡量：同一真实任务下的模型请求数、输入/缓存/非缓存/输出/推理 Token、估算费用与
可信完成耗时，并保持任务成功率、能力、验证与安全不退化。单次请求更小不等于整体更高效；
往返次数、非缓存输入或失败增加时不是收益。

- 每次模型请求都有明确业务目的与类型化归因（`round`、`compaction`、`memory_capture` 等）。
  空闲与管理路径不触发模型请求；后台能力（记忆采集/整理、空闲建议）遵守各自配置契约。
- 模型可见固定输入（控制前缀 + 工具定义）是预算：新增工具、字段、提示块或指引必须计入
  每请求成本。无校验作用的 Schema 噪声（标题、null 默认值、冗余包装）与重复指引在投影层
  移除；校验与模型工具表共用同一份 Schema。
- 宿主已知事实直接投影或随工具结果返回，不让模型重复查询运行时的权威状态；工具结果必须
  携带下一步决策所需信息。
- 工具成功本身不等于进展，相同调用也不自动是无效重复。结构进展事实（相同调用与结果且工作区
  未变、写入工具未改动文件、相同失败重复、文件内容 A→B→A 振荡）可附在既有工具结果上：
  不拒绝调用、不禁止合法重试或等待、不新增模型请求或裁判调用。进展信号只是反馈，不是完成
  权威；按 drive 有界、仅为本轮状态。
- 模型派生的 Requirement（例如 `content` 的 `text` 写成描述句而非字面行）通过既有
  `declare_scope` amend/replace 纠正。用户显式要求、Host 验收与 Automation 授权不可被模型
  降低；存在歧义时保持原限制。
- 每个后台模型调用都要说明业务价值、触发边界与去重条件；不得以关闭用户可见的默认功能
  制造成本收益。
- 压缩/摘要调用不得抬高会话的推理选择：`thinking=off` 保持非推理，显式 `low` 不得被提升为
  `high`，未指定时沿用压缩策略的中档上限。
- 每次真实模型推理（包括 CLI probe、Desktop 连接测试、catalog qualification 等无归属诊断）都以类型化 kind
  进入统一 Usage 账本；Session/Turn 汇总排除无归属诊断。已发送后取消或超时的请求保留实际用量或发送前输入估算
  （不得记零），并与预留、实际报告区分。
- 自动记忆采集必须经持久队列在会话边界批量执行且幂等：不得按回合无条件提取，不得按关键词或长度丢弃候选，
  重启或显式 flush 能排空；跨会话召回只反映已提交或经批准的稳定记忆，显式“忘记”需要真实删除路径。
- 压缩必须保留关键事实（目标、约束、路径、命令、失败原因、下一步）；净收益须计入压缩成本、上下文重建、重复读取与返工。
- Provider 协议差异（拒绝、中断、重试、usage 映射、模型切换）只在 Provider/Protocol 层表达为类型化结果，
  不进入通用循环或业务流程；不得自动切换 Provider。
- 模型可见工具 Schema 与类型化 parser 必须表达同一准入集合：parser 的 `Option` 接受
  `null` 时 Schema 也必须接受，跨 kind 字段必须被拒绝；校验失败应指出具体分支/字段，而非
  只给出笼统的 `oneOf` 文本。
- 稳定提示/工具前缀在轮次与回合间保持字节稳定；每请求变化的状态放在对话之后。能力/工具
  变化是合法的前缀重置。
- Bot、Group、Worker、Automation、Subagent 复用普通 Agent 的执行、上下文、工具与 Provider
  机制；领域工具只做增量，不建立第二套注册表或 Bot 专属白名单。
- 优化必须通过确定性回归门禁（`./dev efficiency`）；涉及模型可见内容的改动还需配对真实
  Provider 证据（交错 A/B、保留失败、对账产品与外部账本）。无法证明收益的优化应回退。
- 不得通过降低任务验收、删除必要工具或检查、关闭验证/沙箱/审批、降低用户推理或输出上限、
  截断证据、或用强制发现往返隐藏能力来换取效率。
