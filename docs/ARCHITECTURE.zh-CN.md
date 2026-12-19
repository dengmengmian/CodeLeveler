# 通用 Agent Runtime 架构

[English](ARCHITECTURE.md) · [文档索引](README.zh-CN.md)

本文档是 CodeLeveler 所基于的通用 Agent Runtime 的受版本控制架构契约。它记录架构决策（ADR-0001）、分层职责、允许的依赖方向、目录归属与迁移表，以及源码/构建/分发策略。可执行门禁位于 `.leveler/architecture-boundaries.json` 与 `./dev arch`；规范性贡献者规则位于 [AGENTS.md](../AGENTS.md)。

## 状态与范围

- **决策：** ADR-0001 — CodeLeveler 是基于通用、领域无关 Agent Runtime 建设的生产级 Coding Agent；CodeLeveler 是消费者，不是 Runtime 的领域边界。
- **当前状态：** Runtime 边界按阶段强制。本文档同时描述当前已强制内容与有意延期的内容，不宣称完整 Runtime 已抽取完成。
- **当前硬边界：** 内核（`leveler-agent-core`）、模型词汇（`leveler-model`）、协议适配（`leveler-protocol`）、Provider Runtime（`leveler-provider`）、通用生命周期（`leveler-lifecycle`）与可选共享目录（`leveler-model-catalog`）已做依赖边界检查。`leveler-storage`、`leveler-tools`、`leveler-execution` 与 Coding Harness 仍带有登记在精确 ratchet 中的耦合。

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

- Generic Runtime crate 只能依赖通用契约与可插拔基础设施，**不得**触达 Product Host（`leveler-app`、`leveler-cli`、`leveler-tui`、`leveler-runtime-host`、`leveler-update`）、Coding/Domain（`leveler-agent`、`leveler-coding-workflow`、`leveler-project`、`leveler-vcs`、`leveler-lsp`、`leveler-definition-trust`、`leveler-foreign-session`、`leveler-coding-context`、`leveler-skills`、`leveler-tools`、`leveler-execution`）或 Evaluation crate。
- Optional Capability（如共享 Model Catalog）可以依赖通用 Runtime/Infrastructure crate，**不得**依赖 Product Host 或 Domain crate。
- Domain crate 可以依赖通用契约和其他 Domain crate，但不得被通用 crate 引入。
- Product Host 可以组合 Runtime、Optional Capability 与 Domain crate；下层绝不得反向依赖。
- 暂未解耦的 Mixed crate（`leveler-storage`、`leveler-tools`、`leveler-execution`、`leveler-memory`、`leveler-skills`、`leveler-schedule`、`leveler-local-transport`、`leveler-core` 内部、`leveler-model` 内部）只能通过 `.leveler/architecture-boundaries.json` 中的精确 ratchet 条目保留现有边。条目必须写明源、目标/实际依赖路径或符号/文件、R1 耦合 ID、现存原因与计划关闭阶段。禁止 wildcard 和自动刷新；已关闭条目列入 `closed_exceptions`，不得重新出现。

### Authority 与机制分离

- Runtime 提供机制；Domain 提供类型化策略、资源 Authority、工具、领域指令与完成语义；Product Host 提供组合、配置、部署与用户交互。
- 领域拥有自己的 Goal/Plan/Requirement/Verification/Review 词汇。通用生命周期只承载机械 Session/Task/Turn 状态与终态类别，不解释“测试通过”“Git 干净”或“代码交付完成”。
- 模型自由文本绝不驱动生命周期、调度、重试、停止、完成或副作用决策。控制决策只用类型化协议、状态、事件、执行结果、证据与安全边界。
- 一个持久事实一个权威源；兼容层只转发或明确转换，不实现第二套状态机。

### 会话持久化与恢复

独立消费者通过 `leveler-engine-core::PersistentEngine::open` 使用自己的状态目录和 `runtime.sqlite`。不需要工作区、产品配置或 Goal 表。每次执行持有 OS 文件锁，恢复使用同一目录的运行时身份、boot 存活证明和单调 epoch。重启后调用 `recover` 结算中断，读取 `history` 和 `events` 后由领域决定下一步。恢复不会自动重放模型或工具调用。

`leveler-coding-engine` 保留 `leveler_engine` 库名、既有客户端事件和 `sessions.db`。它与独立运行时共用输入 WAL、所有权、请求计量、终态事务和恢复判定。通用事件沿用持久行的 ID 与序号，机械事件严格解码，领域数据按命名空间和版本保留。独立构建关闭 Storage 的 `coding` 功能。整个工作区编译时 Cargo 会合并该功能，因此还须单独检查消费者依赖闭包。

### 工具准入与执行证据

独立消费者为每个 ActiveTurn 绑定 `SecureToolHost`、可信 `ToolAuthority` 和审批端口。实现示例见 [Sales](../consumers/sales-agent/tests/real_secure_sales.rs)。宿主只注册可信实现，模型描述和第三方元数据没有授权能力。资源协议 v1 由 authority 解析规范身份、操作、读写范围与版本，只有可自动放行的读取可标为 Read。审批后重新解析资源和工具定义，实际访问时由 authority 核对版本。Full 跳过审批，Assisted 询问写操作，RequestApproval 逐次询问。Coding 保留原有 Permission V2、MCP、只读角色和 sandbox，在准入后锁定工具注册实例。

两个入口共用 `OperationScope`。会话内稳定的 command ID 绑定调用、主体、授权来源、所有者代次、参数和资源指纹。常规模型调用按轮次区分重复 ID。需要跨重启去重的业务应传入稳定的 command ID。准备记录先于通用审批，派发时间记录授权被消费的时刻。执行成功不证明业务生效。只有权威证据能确认生效，未知结果需外部核验，不能自动重发。用户命令回执与 Goal 证据仍各自负责原有事实。

## 目录归属与迁移表

参考目标布局为 `runtime/crates/`、`capabilities/`、`domains/coding/`、`products/codeleveler/`、`apps/`、`tools/`、`configs/`、`docs/`。当前仓库在边界建设期仍将所有 Rust workspace 成员放在 `crates/`。在没有完成依赖/语义隔离前仅移动目录只会增加路径风险，因此迁移分期进行：

| 当前位置 | 逻辑归属 | 目标位置 | 当前可否独立使用 | 允许生产依赖 | 迁移前置条件 / 风险 | 计划阶段 / 状态 |
| --- | --- | --- | --- | --- | --- | --- |
| `crates/leveler-agent-core` | Generic Runtime | `runtime/crates/leveler-agent-core` | 是（kernel 边界已验证） | `leveler-model`（传递 `leveler-core`） | 仅在共享 runtime/ workspace 拆分决策后移动目录 | 目标路径延期；边界门禁已生效 |
| `crates/leveler-model` | 通用运行时契约 | `runtime/crates/leveler-model` | 是 | `leveler-core` | C-07 | 领域通知和修复使用命名空间，历史消息保留原有序列化标签。通知仅供参考，协议修复只能由可信 Harness 发出。 |
| `crates/leveler-protocol` | Pluggable Infrastructure | `capabilities/protocol` 或 `runtime/crates` | 是 | `leveler-core`、`leveler-model` | 仅目录移动；只声明已实现协议 | 目标路径延期；边界门禁已生效 |
| `crates/leveler-provider` | Generic Runtime（可插拔 Provider Runtime） | `runtime/crates/leveler-provider` | P1 资产/目录移出后：是 | `leveler-core`、`leveler-model`、`leveler-protocol` | R1 C-15：catalog/presets/official_facts 与仓库相对资产必须移出 | **P1 已移出**（资产进入 `leveler-model-catalog`）；R2 保持目录位置 |
| `crates/leveler-model-catalog` | Optional Capability | `capabilities/model-catalog` | 是（自包含 crate 与资产） | `leveler-provider`（配置类型）、`leveler-model`、`leveler-core`、`leveler-protocol` | R2 创建为共享模型/Provider 目录数据与资产的单一来源；同步 CLI/xtask/CI 路径 | **R2 已在 `crates/` 完成**；目标目录移动延期 |
| `crates/leveler-lifecycle` | Generic Runtime contracts | `runtime/crates/leveler-lifecycle` | P2 拆分后：是（无内部依赖） | 无内部依赖；`serde`、`thiserror` | R1 C-04：Coding workflow 类型迁入 `leveler-coding-workflow`；wire 字符串不变 | **P2 拆分完成**；目标目录移动延期 |
| `crates/leveler-coding-workflow` | Coding Domain | `domains/coding/leveler-coding-workflow` | 仅 Domain | `leveler-lifecycle` | R2 创建以物理分离 AgentState/Plan/Requirement/Verification/Review/Checkpoint/ChildSpawnSpec；Engine/Storage 仍耦合 | **R2 已在 `crates/` 完成**；目标目录移动延期 |
| `crates/leveler-core` | Foundation | `runtime/crates/leveler-core` | ID / epoch | — | C-06 | Home |
| `crates/leveler-coding-grants` | Coding | `domains/coding/grants` | Coding only | serde | C-05 | Permission V2 |
| `crates/leveler-engine-core` | 通用运行时 | `runtime/crates/leveler-engine-core` | 无工作区持久会话 | Core、Lifecycle、Model、Storage | C-01/C-02/C-26 | 独立消费检查 |
| `crates/leveler-engine` | Coding 适配器 | `domains/coding/leveler-coding-engine` | CodeLeveler 专用 | 通用引擎、Coding 策略及执行端口 | 旧 wire、Goal 和投影 | 保留产品兼容性 |
| `crates/leveler-storage` | Generic Runtime（混合） | `runtime/crates/leveler-storage` | 部分：SQLite store 可复用，schema 混合 | `leveler-core`、`leveler-lifecycle`、`leveler-coding-workflow` 已 ratchet | R1 C-03/C-27：共享 sessions.db 与 69 个迁移；需 P7 增量拆分 | 延期；精确 ratchet；P7 关闭 |
| `crates/leveler-context` | Generic Runtime | `runtime/crates/leveler-context` | 是 | `leveler-model` | 窗口预算、消息配对、折叠、附件身份和历史标记 | R3 已拆分 |
| `crates/leveler-coding-context` | Coding Domain | `domains/coding/leveler-coding-context` | 仅领域 | `leveler-context`、`leveler-definition-trust`、`leveler-model`、`leveler-core` | 编程摘要、工作集、仓库、规则与文件状态 | 规则审计事件由 Coding 适配层持有 |
| `crates/leveler-tools` | Generic Runtime / Coding tools（混合） | `runtime/crates/leveler-tools` + domain tools | 部分：MCP/registry 核心混合 Coding 工具上下文 | 多个 domain crate 已 ratchet | R1 C-10/C-11：ToolHost 准入 + 通用 ToolContext + effect 声明；P5 | 延期；精确 ratchet；P5 关闭 |
| `crates/leveler-execution` | Pluggable Infrastructure / Coding Authority（混合） | `capabilities/execution` + `domains/coding/authority` | 部分：process/PTY/OS sandbox 可复用；Git/shell/workspace 规则混合 | `leveler-core`、confine crates | R1 C-13/C-14：拆分通用 OS Authority 与 Coding Authority；P5/P6 | 延期；精确 ratchet；P5/P6 关闭 |
| `crates/leveler-memory` | Optional Capability（混合） | `capabilities/memory` | 部分：机制混合 workspace/git scope | 无内部依赖 | R1 C-19：scope/policy 注入；其他产品需非 Coding memory | 延期；P7+ 候选 |
| `crates/leveler-skills` | Optional Capability（混合） | `capabilities/skills` | 部分：解析/索引机制；Coding roots/trust | `leveler-core`、`leveler-definition-trust` 已 ratchet | R1 C-20：可注入 roots/trust 策略 | 延期；P7+ 候选 |
| `crates/leveler-schedule` | Optional Capability（混合） | `capabilities/schedule` | 部分：trigger/occurrence 引擎；产品动作/workspace | `client-protocol`、`local-transport`、`os-helper` 已 ratchet | R1 C-21：动作/workspace/runtime 协议抽取 | 延期；P7+ 候选 |
| `crates/leveler-local-transport` | Infrastructure（混合） | `capabilities/local-transport` | 部分：握手/帧；产品协议 body | `client-protocol`、`lifecycle`、`win-local-ipc` 已 ratchet | R1 C-22：通用 envelope body + 产品适配器 | 延期；P7+ 候选 |
| `crates/leveler-browser`、`-cua`、`-media`、`-win-confine`、`-linux-confine`、`-win-local-ipc`、`-os-helper` | Optional Capabilities / Infrastructure | `capabilities/*` | 是（平台 caveat；os-helper 产品身份） | `leveler-core`（如适用） | 仅目录移动；os-helper 身份参数化后续（R1 C-23） | 目标路径延期；边界门禁已生效 |
| `crates/leveler-native` | Optional Domain Capability（mail） | `capabilities/native` 或垂直领域 | 仅 Domain capability | `leveler-execution`、`leveler-os-helper` | R1 C-23：保持在核心外；mail 动作不进 runtime | 延期；不作为 runtime 依赖 |
| `crates/leveler-agent` | Coding Domain Harness | `domains/coding/agent` | 否（按设计属 Coding 领域） | Domain + 通用契约（允许范围内） | R1 C-11/C-22：ToolHost 准入抽取在 P5；Coding 提示词留此 | 延期；边界门禁生效 |
| `crates/leveler-definition-trust`、`-foreign-session`、`-lsp`、`-project`、`-vcs` | Coding Domain | `domains/coding/*` | 仅 Domain | `leveler-core` 等 | 仅目录移动；Coding 路径/trust 策略 | 目标路径延期 |
| `crates/leveler-app` | Product Host / Composition Root | `products/codeleveler/app` | 仅产品 | 组合全部 | R1 C-17：通用 RuntimeBuilder 延至 P7 | 延期 |
| `crates/leveler-cli`、`-tui`、`-runtime-host`、`-update`、`-client-protocol` | Product Host / Client | `products/codeleveler/*` | 仅产品 | 产品组合 | R1 C-16/C-17；`runtime-host -> app` 已 ratchet | 延期；精确 ratchet |
| `apps/leveler-desktop` | Product Client | `apps/leveler-desktop` | 仅产品 | CLI bridge/desktop protocol | 保持既有产品构建路径 | 不变 |
| `crates/leveler-eval`、`-test-support`、`xtask` | Development / Evaluation | `tools/*` | 仅开发 | dev 工具 | 不作为 Runtime 生产依赖 | 目标路径延期 |
| `consumers/sales-agent` | 永久独立 Consumer fixture | `consumers/sales-agent` | 是（workspace 外；源码/路径消费者） | 仅批准的通用 crate | 真实非 Coding 验证；asset-free 拷贝消费者；不得依赖 CodeLeveler app/CLI/TUI | **R2 创建** |
| `consumers/generic-lifecycle` | 永久 Generic Lifecycle Consumer fixture | `consumers/generic-lifecycle` | 是（仅通用 lifecycle） | `leveler-lifecycle` | 证明 lifecycle 消费者生产闭包不含 Coding workflow/agent/product；wire 兼容回归 | **R2 创建** |

`configs/` 继续作为仓库本地配置包位置（开发者按仓库覆盖 `configs/{providers,models}`）。随产品发布的正式模型/Provider 预设现在与其所有者一起位于 `crates/leveler-model-catalog/assets/{models,providers}` 并从那里内嵌。`configs/example.yaml` 保留为参考文档。

## 源码组织、依赖分发与部署形态

三者是独立决策（R1 `distribution-and-versioning.md`）：

1. **源码组织：** 继续同一 Rust workspace，建立硬依赖边界与真实独立消费者。在出现真实第二消费者、公共契约稳定、独立 CI 与版本策略之前，不拆仓库、不发布公共 crate。共享源码保持单一事实来源，不为产品集成复制或 Fork Runtime 代码。
2. **依赖分发：** 长期在同一实现下支持两种复用形态：
   - **Rust Library：** 消费者通过 Cargo 依赖版本化 Runtime crate 并编译/链接；产品构建可按需复用兼容 Cargo 缓存。更新静态链接 Runtime 后相应产品必须重新构建发布。最终用户无需安装 Rust 或 CodeLeveler。公开契约与内部实现分开，逐步建立兼容与版本策略。
   - **Runtime Host：** 由同一 Runtime 库构建的独立进程及类型化协议。产品可随安装包分发 Host；兼容协议下 UI/Host 可分别升级。不得成为第二份 Runtime 实现，产品默认不共享同一进程或数据库。R2 只确立原则，不实现完整通用 Host。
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
