# CodeLeveler 开发规则

适用于本仓库的开发代理和贡献者。源码构建见[贡献指南](CONTRIBUTING.zh-CN.md)，按任务从[文档索引](docs/README.zh-CN.md)查阅相关契约。若存在 `lessons.md`，先检索与本任务相关的记录，新增记录只写可复用的纠正、约束和环境陷阱。规则与实现冲突时说明冲突，并在任务范围内修正对应的规则或实现。

## 产品目标

CodeLeveler 的长期目标是同时成立的四项能力，权威定义与验收维度见[产品质量目标](docs/PRODUCT_QUALITY.zh-CN.md)：

| 目标 | 含义 |
| --- | --- |
| Reliability | 执行、状态、持久化、安全与交付证据都与事实一致 |
| Continuity | 对话、任务、上下文、记忆与能力自然衔接，不因内部状态割裂 |
| Autonomy | 模型自主理解、规划、发现能力、恢复异常并完成业务任务 |
| Efficiency | 在质量、安全和上下文完整的前提下减少无效消耗 |

模型负责语义理解与执行决策，Harness 负责事实、身份、状态、权限、安全、持久化、执行和证据。底层机制应可靠但尽量不被用户和模型感知；能力服务于同一执行过程，不形成功能孤岛。

## 验证策略

在仓库根目录运行 `./dev help` 查看开发入口。Rust 工具链见 [`rust-toolchain.toml`](rust-toolchain.toml)，窄范围 Cargo alias 见 [`.cargo/config.toml`](.cargo/config.toml)。

| 场景 | 验证方式 |
| --- | --- |
| 普通 Rust 改动 | 优先 `cargo test -p <package> --lib <filter>` 或 `cargo test -p <package> --test <target> <filter>`。需要单独验证编译时运行 `cargo check -p <package>` |
| UI、文档、配置或其他语言 | 用对应工具链运行相关检查。界面验证真实交互或渲染，文档检查链接和公开契约，配置检查语法与实际消费结果 |
| 目标测试覆盖不足或触及跨层契约 | 扩大到受影响的 crate、target 或运行时边界。依赖、feature 或构建配置变化按实际影响扩大编译范围 |
| Commit / PR gate 或要求完整验证 | 使用现有 gate。涉及 Rust 时包括 fmt check、workspace check / clippy 和确定性测试 |
| Release / RC | 通过 `./dev` 走外部实验室的 `release_check.py` 和后续 `rc_check.py`，覆盖 release build、确定性门禁、eval、TUI / dogfood 和必要的性能与完成率检查 |

- 常规开发只做最小充分验证，达到验收条件即停。全 workspace tests、all-features check、全量 clippy、release build 和发布级 dogfood 留给相应门禁或有明确技术原因的任务。
- `./dev fmt` 只格式化本任务涉及的 Rust 文件。`.leveler/config.yaml` 的 `verify` 服务显式 Gate / Release，真实宿主行为仍需实际观测。
- 验证应直接观察目标行为。例如终止进程要确认此前存在、操作后消失。区分产品、测试、环境、网络和证据采集失败，记录实际结果及任何未验证项。
- 本机安装入口是 `/opt/homebrew/bin/leveler`。安装本地构建时保留 Homebrew symlink，用临时文件和原子 rename 替换它指向的二进制。避免用 `cargo install` 创建 `~/.cargo/bin/leveler` 副本。既有进程的重启需要单独授权。

## 任务与授权

先确定用户目标、预期行为、改动范围和验收条件。已有授权在本任务内继续有效。产品的 Permission Mode 只描述运行时行为，开发操作遵守下表。

| 动作 | 授权 |
| --- | --- |
| 阅读、诊断、本地验证、范围内可逆修改 | 直接执行。修复既有行为前先复现和定位 |
| 变更数据库结构、权限模型、API 契约、核心模块或架构职责，以及大范围重构 | 说明方案、责任归属、影响和替代路径，获得批准后实施 |
| 部署、重启、线上写入 | 先准备可审查结果，再确认具体线上动作 |
| 创建或切换分支、创建或删除 worktree、commit、push、rebase、reset、破坏性删除 | 各项均需明确授权。“提交”只授权本地 commit，新增范围或不同远端操作需单独授权 |

- 保留用户已有改动，只清理自己产生的临时文件、调试代码和未使用项。高风险动作的授权适用于完整操作。
- Git 提交的 author、committer、message、trailer 和 `Co-Authored-By` 均不得带 Codex / AI 标识。CodeLeveler 产品的 co-author 功能按其自身契约运行。
- 可拆分真正独立的子任务，各子代理共享同一任务生命周期、权限、所有权和事实来源。若项目已有 OpenSpec，契约与架构变更沿用其流程。

## TDD 与调试

1. 复现问题，记录环境、输入、触发条件、预期和实际结果，定位到负责该行为的层。
2. 先写最小回归测试，锁定可观察行为与关键边界。确认它因目标行为缺失而失败。编译、fixture 或环境错误不算跑红。
3. 在责任归属处做最小修复，先跑绿目标测试，再按「验证策略」覆盖受影响范围。确有必要的重构在测试保护下小步进行。
4. 暂时无法复现时，只增加必要的观测并说明缺失证据。禁止猜测式补丁、静默吞错和伪造成功。

文档、注释、格式化、机械重命名、行为等价移动、已有测试完整覆盖的死代码删除，以及纯视觉或难以单测的构建、CI、配置改动无需制造 Red。UI / OS 行为可用可重复的手动步骤、集成、契约或 E2E 测试锁定。Mock 限测试及明确标记的本地调试，验收以实际行为为准。测试关注真实行为与边界，测试断言应捕捉回归。

## 核心原则

- Harness 是模型能力放大器，不追求缩小模型之间的能力差距，也不因 Harness 自身设计降低任何模型的上限。消除 Harness 引入的限制、认知负担与执行开销，让模型充分发挥原生能力；模型负责理解与决策，Harness 负责事实、身份、状态、权限、安全、持久化、执行和证据。
- 模型可见工具契约遵守[工具设计规范](docs/TOOL_DESIGN.zh-CN.md)：Schema、parser、结果、权限与回归测试同源；条件必填由 Schema 表达，parser 复核；不得静默忽略会改变执行语义的参数。
- 让每个模型尽可能发挥自身能力。Harness 提供上下文、能力与可靠反馈，避免为了让模型表现趋同、压缩 Token 或追求表面稳定而限制推理、探索与自主执行。宿主权限与安全边界照常有效。
- 优先正确、可证明、简单、可维护。按实际问题选择最直接的方案，改动只服务本次目标。一个持久事实对应一个权威源，在责任归属处修复错误。
- 用真实观测验收用户关心的行为。模型声明、日志、成功状态和工具结果需要对应验收条件，证据不足时标明未验证、`unknown` 或 `blocked`。
- 安全拒绝不得让用户输入无声丢失；所有合法输入入口（含 Clarification、运行中追加、Tab / Esc 与 Resume）共用同一套凭据准入与恢复契约。脱敏掩码是展示内容，不是可提交的原始输入；ACK 未送达不等于业务未准入。

## 多模态用户输入

- 图片是用户消息的组成部分。图文消息在准入、输入 journal、下一轮模型请求、Esc 晋升、Tab 队列、Compaction 与 Resume 中保持同一消息身份；客户端的图片预览不等于模型收到图片，只有实际 Provider 请求和持久化行构成证据。
- 运行中追加的图片进入当前 Turn 的下一次请求，不取消在途请求或工具，不重建 Task / Goal / Plan。Agent 提问的图片回答以同一 clarification 身份结算并在恢复后重放。
- 模型不支持视觉时必须明确拒绝并保留完整草稿；禁止静默丢图、自动切换模型、第三方 OCR，或用文件名 / 描述冒充原始图片。
- 折叠只把内容移出活跃上下文，不删除 Session 的持久历史：图片保留稳定内容身份与来源，模型可通过受权的 Session 能力按需重开；不自动重放全部历史图片，也不无限扩大 carry。
- 内容寻址只负责完整性与去重，不是授权。附件归属来自该 Session 的真实导入（含草稿）或已持久化消息；仅知道另一 Session 的 sha256 不构成访问权。
- 效率归因区分模型必要 / 冗余工作、Harness 直接 / 诱发开销、工具摩擦、Provider 与 Driver；模型继续执行不自动等于模型自身是额外开销的根因，也不得为降低 SCT 强制结束或删减必要验收。

## 架构门禁

- 模型负责理解与决策，领域 Harness 负责 Coding / Review 等领域语义和完成判断，Runtime 管理生命周期、机械状态和持久化。能力层提供可复用能力，宿主执行权威拥有真实副作用，客户端投影运行时事实。
- Provider 差异在协议层适配，按真实能力协商，缺少必要能力时关闭依赖功能。Runtime 的机械语义对不同模型保持一致，规划和下一步动作由模型决定。
- 工具只将结构化调用转发到能力与宿主权威。文件、进程、权限、审批、sandbox 和写入走唯一宿主路径。通用层保持对领域和产品的独立，持久事实写入其权威状态。
- 子 Agent 的角色语义属于领域层，生命周期、持久化、所有权、权限、取消和结算与父任务共用运行时边界。
- **禁止用模型自由文本驱动控制流。** 调度、工具调用、重试、暂停、恢复、停止、Goal 完成与最终交付只依据明确协议、类型化状态、事件、执行结果、验证证据和安全边界。改动这些路径时验证同一结构化输入换措辞或语言仍得出相同控制决策。约定的命令语法和结构化解析按各自协议处理。
- 修改 Foundation、Runtime、Capability、Authority 或跨层路径前先确定职责、依赖方向和契约。新增 crate、trait、管理器、注册表或框架须有真实的第二个消费者、依赖倒置、确立安全 / 协议 / 持久化 / 生命周期边界或可证实的耦合问题。重构前查阅生产代码并确认实际问题。Rust 的编译单元是 crate。
- 生产 `unsafe` 必须经审查。`leveler-execution` 中没有安全等价方案的 OS `unsafe` 保持最小范围并说明理由。保留必要的局部 lint 例外，禁止扩散到其他 crate。

## General-Purpose Agent Runtime Architecture

CodeLeveler 是基于**通用、领域无关的 Agent Runtime** 建设的生产级 Coding Agent；CodeLeveler 是 Runtime 的消费者，而不是 Runtime 的领域边界。长期定义为：

```text
CodeLeveler
= Leveler Core (Generic Agent Runtime)
+ Coding Harness / Coding Authorities
+ CodeLeveler Client

Generic Agent Runtime
  ├── CodeLeveler（Coding Domain）
  ├── Personal Agent
  ├── Enterprise Agent
  └── Other Agent Products
```

- **分层与依赖方向**：必须分离 Generic Runtime、Optional Capabilities / Infrastructure、Domain Harness / Extensions 与 Product Hosts / UI。依赖方向必须指向通用契约；Generic Runtime **MUST NOT** 依赖 Product App、CLI / TUI / Desktop、Coding 专属工具、提示词、工作流或验证语义，也**MUST NOT** 以存在 Git 仓库或 Coding Workspace 为前提。
- **职责**：Runtime 提供机制（Agent Loop、回合/任务生命周期、Context、工具执行与准入、权限表达、事件、持久化/恢复、可观测性）；Domain 提供类型化策略、资源 Authority、工具、指令与完成语义；Product Host 提供组合、配置、部署与用户交互。
- **单一权威**：必须保留唯一权威的 Runtime 实现与唯一事实源；**MUST NOT** 为产品集成复制、Fork Runtime 或维护重复状态机。
- **抽象纪律**：优先复用既有契约；新增 crate、trait、管理器或框架必须具备真实的第二消费者、依赖倒置、安全/协议/持久化/生命周期边界依据。**MUST NOT** 用模型自由文本硬编码生命周期、调度、恢复、停止、完成或副作用确认。
- **两种复用形态**：同一份共享实现必须同时支持 Rust Library 嵌入与独立 Runtime Host；外部消费者 **MUST NOT** 依赖完整 CodeLeveler 安装、产品二进制（CLI / TUI / Desktop）或用户数据环境（`~/.leveler`、产品数据库）。Host 不得形成第二份 Runtime 实现。
- **独立性证明**：以语义归属、直接/传递生产依赖闭包、可选 Feature 组合、独立构建与独立运行证明，不以物理目录名、改名或 Feature 隐藏耦合证明。
- **渐进迁移**：源码组织、依赖分发方式与部署形态是三个独立决策。**MUST** 先隔离语义与依赖，再移动物理目录；**MUST NOT** 为了目录对称做提前搬迁、提前拆仓或发布未验证的公共 crate。
- **产品回归消费者**：CodeLeveler 是强制性的生产级回归消费者。Runtime 改动必须保持现有行为、安全契约、数据/wire 兼容、恢复、可靠性与可接受的效率。
- **证据要求**：按适用范围执行架构门禁（`./dev arch`）、独立 Consumer、真实 Provider 与真实产品回归；仅 Mock / Scripted 证据不能证明生产级 Runtime 就绪。

目录归属见[架构契约](docs/ARCHITECTURE.zh-CN.md#目录归属)。共享内核在 `runtime/`，可选能力在 `capabilities/`，Coding 在 `domains/coding/`，产品入口在 `products/codeleveler/`，其中 `desktop/` 是桌面端，`packages/` 存放产品展示组件。独立消费者在 `consumers/`，开发工具在 `tools/`。移动包时同步核对 `./dev arch`、独立构建与实际生产依赖。

- Runtime Core 负责机械生命周期、类型化状态、工具调度、权限、执行事实、持久化与恢复。
- Coding Harness 负责工作区、Git、Diff、编程提示词、代码工具、测试、Review 和编程任务完成判断。
- Authority 拥有文件、进程、Git、网络及其他真实副作用。
- Client 只投影状态和提交类型化命令，不得绕过 Runtime 修改持久事实。
- 个人助理和其他垂直业务通过各自的 Domain Harness 与 Authority 接入，不得把业务语义写入共享核心。
- Leveler Core 是可被 CodeLeveler、MuxLayer assistant-host 及未来其他 AI 产品共同使用的共享内核；共享内核不得反向依赖 CodeLeveler 产品层。
- 仅因未来可能复用，不足以新增 Crate、trait、manager 或框架；抽象必须对应真实消费者、依赖倒置或已经证实的边界问题。

触及 Runtime、Session、Tool、Approval、Memory、Secret、Provider、Persistence、Recovery 或子 Agent 时，必须检查是否把 Coding 或其他产品语义引入共享核心。共享边界变化属于架构职责变更，需先说明方案、影响和替代路径并获得批准。架构边界、目录归属表与门禁配置由版本控制下的 `docs/ARCHITECTURE.md` / `docs/ARCHITECTURE.zh-CN.md` 与 `.leveler/architecture-boundaries.json` 维护；临时进度与实现记录按阶段保留在 `docs/dev/`。

## Permission Mode 产品契约

| 模式 | 运行时行为 |
| --- | --- |
| Full（`FullAccess`） | 对已实现能力跳过 CodeLeveler 所有权限和 sandbox 限制，审批为 0。覆盖文件、外部路径、HOME、凭据、Git remote、网络、进程控制及未来已实现能力 |
| Auto（`Assisted`） | 普通开发动作默认允许。危险操作、敏感凭据或控制其他任务等高风险动作在准入阶段 ASK。执行层按该次批准执行明确动作，授权不扩展到后续调用 |
| Restricted（`RequestApproval`） | 在目的地和资源边界内执行。无法可靠约束时明确返回 ASK、DENY 或 Unsupported |

- **Full**（`FullAccess`）：完全放开。CodeLeveler MUST NOT ASK、DENY 或施加权限 / sandbox 限制；文件、外部路径、HOME、凭据、Git remote、网络、进程控制及已实现的未来能力均适用，不得逐项补 allow。审批次数必须为 0。
  - 显式 `--deny-network` 是运行级限制，Full 不撤销；后端无法强制时明确失败。
- **Auto**（`Assisted`）：普通开发动作默认允许；危险、高风险、敏感凭据或控制其他任务的动作在 admission ASK。批准冻结在本次明确动作上，执行层不再次拒绝同一动作，也不扩大到之后未批准的调用。
- **Restricted**（`RequestApproval`）：使用目的地和资源边界；无法可靠 enforce 的范围明确 ASK / DENY / Unsupported，永不静默扩权。
- Full 优先于 NetworkScope、Resource Grant、Credential Broker、Git Effect、进程所有权、只读权限 overlay 与 capability permission。能力不存在、参数无效、OS / 程序 / 外部服务失败仍如实失败；取消、超时、日志持久化和资源回收仍归 Runtime。
- Once / Session / Project 授权只对可重新绑定并校验的真实 resource 复用；模型声明、客户端状态和描述文本不能创造 authority。常设 Allow 与自动审批保留适用配置的资源范围，详见[安全策略](SECURITY.md#approval-rules-and-resource-boundaries)。

## 契约质量与用户直接执行

- **Host-Known Facts**：宿主已经可靠掌握的事实（Requirement identity、evidence 状态、cwd、执行结果、Effect 是否发生）不应要求模型重复计算或声明。可投影确定性状态、已有 Requirement、缺失证据和合法修复路径；不得自动改变用户业务目标、Requirement 实质类型或 target，不得接受未执行操作。
- **Effect Preservation**：已经成功执行的一次性操作不因后续无关变化被重新执行；Effect 的完成证据是执行事实本身。
- **First-Pass Contract Quality**：完成契约同时评价正确接受、正确拒绝、首次成功率、可避免摩擦和恢复成本；不能只以 schema 测试通过认定效率成立。
- **User Direct Execution**：用户直接执行（`!command`、集成终端）与 Agent 工具执行具有不同授权语义；用户自己的命令不以 Agent 权限围栏为前提，但仍保留 provider 凭据清理、所有权和生命周期。
- **Zero Model Execution**：用户命令、交互式终端和系统认证不产生模型请求。普通命令直接执行并显示真实输出与退出状态；需要终端的命令进入 Runtime 持有的 PTY。客户端不能把命令改写成消息、工具调用或自然语言计划来“代执行”。
- **Approval Integrity**：一次审批绑定请求 ID、所属 Session、实际 tool call、动作指纹和仍有效的生命周期；一次消费后不可重放，跨 Session 不得答复，已取消、已结算或 Runtime 重启后的请求不得重新激活。审批凭据不得由模型、客户端名称或描述文本创造。
- **Authorization Isolation**：Runtime 连接权限不等于用户直接执行授权。Runtime token 是控制面凭据，Agent 命令在非 Full 模式下不得读取；TCP 对端不得提交直接执行或终端操作，不得创建/切换 FullAccess，也不得退役 Runtime；非 Full 的文件工具与 Agent 命令不得写全局 hooks / permissions，文件工具不得读 `secrets/`；无法可靠证明授权的平台必须 fail closed，而不是依赖客户端名称、`origin` 或 JSON 字段。
- **Native Terminal Interaction**：用户应能在 CodeLeveler 内完成系统允许的真实终端交互和认证。交互式 stdin、密码无回显和全屏程序需要真实 PTY，不能用命令名猜测或非 PTY 进程冒充。TUI 的 `!command` 由 Runtime 创建并持有 PTY，前台客户端只转发按键与终端字节；交互输入和终端输出不进入 Session DB、日志、Memory 或 Provider 请求，只持久化命令、cwd、退出状态等执行事实；退出后客户端必须恢复界面，前台命令同时只允许一个。
- **Sensitive Input Protection**：交互终端输入不得进入模型、普通 Session DB、日志、Memory 或 Provider 请求；无法可靠辨别敏感内容的交互输出应限制自动持久化与共享。
- **Recovery Integrity**：Runtime 崩溃或重启后，没有终态事实的前台执行必须投影为 `unknown`，不得显示为 Running；不得自动重放未知外部副作用。macOS 上非 PTY 用户命令由 Runtime 建立的孤儿清理守卫在 Runtime 被 SIGKILL 时终止其进程组；无法建立守卫时命令不得开始。
- **End-to-End Efficiency**：保留 BCT、SCT、VCT、Closeout、Provider 区间、缓存、直接与诱发开销；没有真实基线、样本数和口径的收益标记为估计或 `UNKNOWN`。
- **Model Native**：不通过增加重复控制面、重复状态或自然语言生命周期分类器解决上述问题。

## 工程与安全

- 只做需求内的改动。避免顺手重构、依赖升级、无消费者配置和一次性抽象。注释解释约束与不变量，代码注释和 Rust doc comment 用英文，产品文案跟随界面语言。
- 外部输入按信任边界校验类型、长度、范围、编码、路径和 schema。检查触达的 SQL、shell、HTML、模板、正则、URL 与路径中的注入或越界，优先参数化、结构化参数、转义、allowlist 和可验证的资源身份。
- 在实际访问资源的边界校验身份、过期、撤销及 owner / role / tenant 授权。源码、Git 历史、日志、UI 和错误不得泄露密钥。对外错误隐藏堆栈、SQL 原文和内部路径或主机名。内部诊断保留必要语义并脱敏。触达随机数、加密、TLS、依赖时检查安全性、版本和供应链。
- 保留用户、环境、内部、不变量、可重试与不可恢复错误的语义。fallback 只用于契约规定或语义等价的路径。并发改动检查所有权、取消、超时、顺序、幂等、共享状态、进程生命周期、迟到事件和资源回收。只在测试时间行为时用 sleep 驱动同步。
- 明确拒绝不得发布 `Running` 或推进任务所有权，也不得留下"结果未知"的幽灵 receipt。恢复门禁的证据必须能到达客户端；未确认的外部副作用不得自动重放，已确认或已失效的证据不得被迟到事件重新激活。
- 网络断线或响应丢失时按协议保留未知结果，考虑部分成功、重复、乱序、限流和非法响应。发送成功只证明发送动作。

## 专项工作

| 类型 | 要求 |
| --- | --- |
| Review | 默认只评审。按正确性、安全、性能、可读性、风格排序。区分必改、建议、疑问。必改给影响、触发条件和修复方向，疑问说明缺少的证据。没有问题时直说，评审聚焦真实问题与本次范围 |
| 安全审计 | 按高、中、低报告真实风险，提供影响、触发条件与修复方向 |
| UI / UX | 验证相关的加载、空、错误、禁用、长内容、窗口变化、键盘、焦点、溢出与破坏性操作。纯视觉可用手动验收，状态变化优先做行为测试 |
| 文档 | 说明用途、约束和可复制示例。公开契约变化同步相关 README、帮助、API 文档、注释及配置。顶层双语文档使用 `.zh-CN.md` 后缀，架构语义同步两版 |

## 内部文档

所有新生成的内部文档（报告、审计、验收记录、调查笔记、设计草案等）统一放到 `docs/dev/`。该目录由 `.gitignore` 排除，不进入公开源码树；只有确认需要公开的文档才移出到正式位置。

## 专项收尾与工程状态

专项收尾必须记录：实际修改的工作区、Branch / Worktree、当前 HEAD、是否已提交、是否已合入目标主线、是否已推送、构建是否来自已提交源码、本地安装是否更新、测试证据对应的 Commit，以及是否存在未归集的有效代码或其他并行任务的改动。

工程状态必须区分，不能互相替代：

| 状态 | 含义 |
| --- | --- |
| IMPLEMENTATION COMPLETE | 代码或文档改动完成 |
| VALIDATION COMPLETE | 验收条件有真实证据 |
| COMMITTED | 改动已进入本地 Commit |
| INTEGRATED | 改动已进入目标主线 |
| INSTALLED | 本地安装产物与目标 Commit 一致 |
| RELEASED | 已发布并完成发布后验证 |

代码完成但未合入目标主线时必须标记 `NOT INTEGRATED`，不得用“全部完成”描述。记录保持轻量，只在专项收尾、发布和交接时执行，不为日常开发增加机械手续。

## 输出与完成

- 默认中文，结论先行。对比、评审和任务拆解优先用表格，简单问题直接回答，开发反馈用必改、建议、疑问。说明改动、实际验证、必要的剩余风险和验证缺口，Bug 附根因及复现证据。
- 交付前检查范围、复杂度、错误路径、重复事实、文档和临时代码。目标已达到、相关验证通过且无新增阻塞时结束。提交和推送按任务授权执行。
