# CodeLeveler 产品质量目标

[English](PRODUCT_QUALITY.md) · [文档索引](README.zh-CN.md) · [项目首页](../README.zh-CN.md)

本文是 CodeLeveler 长期产品质量目标的权威定义。具体实现、配置和命令以对应文档为准；验收以真实行为、持久化事实和可复核证据为准，不以状态字段、日志、测试名称或模型自述代替结果。

## 四个长期目标

| 目标 | 定义 | 主要关注 |
| --- | --- | --- |
| Reliability（可靠性） | 执行、状态、持久化和交付在正常与异常条件下都与事实一致 | 执行正确性、用户意图完整、持久化事务、并发、崩溃恢复、安全与权限、证据真实性、Provider 请求与 Usage 账本 |
| Continuity（连续性） | 任务、对话、上下文、记忆、工具和能力自然衔接，不因内部状态切换而割裂 | 追加指令、Esc 晋升、Goal / Plan、Compaction、Resume、Memory、Skill、MCP、后台任务、Subagent、TUI / Desktop 投影 |
| Autonomy（自主性） | 模型自主理解、规划、发现能力、选择工具、恢复异常并完成业务任务 | 多消息意图综合、自主能力发现、长任务持续、完成判断、异常恢复；Harness 不用自然语言关键词或固定短语替代模型决策 |
| Efficiency（效率） | 在质量、安全、上下文完整性和验收标准不降低的前提下减少无效消耗 | Token、模型请求、工具调用、重复执行、上下文冗余、等待和交互摩擦；没有真实基线证据的优化不强做 |

四个目标同等重要。效率提升不得以降低正确性、安全性、上下文完整性、自主性或验收标准为代价。

## 核心产品理念

CodeLeveler 构建可靠、连续、自主、高效的 Agent Harness：

- Harness 增强模型能力，而不是成为模型发挥能力的障碍。
- 模型负责语义理解、推理、规划、能力发现和执行决策；Harness 负责事实、身份、状态、权限、安全、持久化、执行和证据。
- 底层机制可以复杂，但应自然融入 Agent 的工作过程；用户和模型在正常执行中几乎感受不到 Harness 的存在。
- 能力（Memory、Skill、MCP、Goal、Plan、后台任务、Subagent、Verification、Review）服务于同一执行过程，不形成彼此割裂的功能孤岛。

## 统一验收维度

| 目标 | 最低度量 | 证据要求 |
| --- | --- | --- |
| Reliability | 业务任务完成率、输入丢失次数（含图片）、重复投递次数、Runtime 状态错误、崩溃恢复结果、虚假完成次数、安全 / 权限错误、交付证据完整性 | 真实 Session、Runtime Events、持久化行、Provider 实际请求、进程级故障注入、回归测试结果 |
| Continuity | 普通追加同 Turn 成功率、图文追加成功率、Esc 自动晋升成功率与耗时、意图连续性、Memory / Compaction / Resume 连续性（含附件关联）、跨能力衔接、不必要的重启次数、UI 重复消息与状态错误 | 真实 TUI / Desktop 屏幕或事件、同一 Session 的请求与 transcript、恢复后状态 |
| Autonomy | 真实业务完成质量、自主 Skill / Memory / 能力选择、自主异常恢复、用户介入次数、Harness 错误拒绝次数、形式化契约往返、执行绕行 | 真实模型请求、工具调用记录、Goal / Plan 记录、人工干预记录 |
| Efficiency | Wall Time、Input / Output / Cached Tokens、Cache Hit、模型请求、工具调用与错误、重复调用、Superseded 请求、能力激活、峰值上下文、模型与外部工具费用、无效等待 | Provider Usage、模型请求账本、工具调用账本；标明基线、口径、样本数和已知限制 |

没有可信数据的指标标记 `UNKNOWN` 或 `N/A`。不同任务、模型、权限、配置或缓存条件不能直接归因于 Harness。

## Compaction 上下文保真

Compaction 的验收以模型实际收到的请求和真实持久化事实为准，不以摘要自述、fold 次数或状态字段代替：

- 第一条真实用户任务是任务锚点；Host objective pin、fold 面包屑、后台任务结果和 synthetic 行不是任务锚点。
- 被 fold 折叠的用户消息以有界、确定性的 carry 行保留原文；来源与身份由 Harness 记录，Harness 不通过自然语言判断哪条消息重要。
- carry 在连续 fold、Context Rebuild 和 Resume 后保持一致；每次 fold 只有一行 carry，已可见的消息不重复注入。
- 相同文本的不同用户消息按出现次数保留；文本内容不是消息身份。
- 容量上限必须显式、可复现；只在真实超限时淘汰，并优先保留最新内容。
- 摘要与 Runtime 确定性事实冲突时，以 Runtime 事实为准；摘要不能解除用户约束。
- 确定性回归与真实模型压力证据分别报告，未触发目标路径的样本不计为对应路径 PASS。

## 多模态用户输入

图片是用户消息的组成部分，不是一种独立的特殊操作：

- 在空闲、执行中、等待回答、Goal / Plan、待发送和 Resume 等合理输入阶段，图文表达能力保持一致；Runtime 是唯一交付权威，客户端的图片预览不等于模型收到图片。
- 图文消息以完整消息身份准入、持久化、恢复与去重：文本、附件引用和输入来源属于同一条消息，不出现"文本已提交而图片仍在草稿"或部分投递。
- 运行中追加的图片进入当前 Turn 的下一次模型请求，不取消在途请求或工具，不重建 Task / Goal / Plan；Agent 提问的图片回答以同一个 clarification 身份结算，并在 Runtime 重启后重放。
- Esc 晋升、Tab 队列、编辑与撤回保持消息与图片的关联；投递失败时完整保留草稿，结果未知时不得通过重发猜测。
- 支持视觉的模型按各自 Provider 协议装配图片；不支持视觉时明确拒绝并保留草稿，禁止静默丢弃、自动切换模型或用 OCR / 摘要冒充原始图片。
- Compaction 与 Resume 保留可追溯的附件关联：折叠可以移除图片字节，但不能无声抹去"该消息带图片"的关系；已折叠内容不得冒充当前视觉证据，也不因 Resume 无条件重放全部历史图片。手动 `/compact` 使用同一次折叠：任务锚点和最新一轮保持原文，被折叠的用户消息保留原话与图片身份。

## 历史证据恢复

活跃上下文中的信息可以有限淘汰，但淘汰不能无声破坏用户输入的历史可访问性：

- 图片、文件和其他附件具有稳定的内容身份与来源类型（普通用户消息、运行中追加、Agent 提问回答、工具产物）。折叠只移动活跃上下文，不删除 Session 的持久历史。
- 模型可以通过既有、经过权限校验的能力按需重新取得必要的历史证据；Harness 不要求把全部历史图片持续发给模型，也不在每次 Compaction 后自动重放。
- 图片序号是显示标签，内容引用才是身份；文本相同、图片不同或图片相同、消息不同的历史都能被分别定位。
- 引用只在所属 Session 内可解析。知道另一 Session 的 sha256 不构成访问授权；重新上传相同字节到目标 Session 是合法的重新导入。
- 媒体对象损坏、缺失或无法解码时明确失败，不用 OCR、摘要、文件名或模型记忆冒充原始视觉证据。
- 超出有界 carry 容量的旧图片仍可通过会话历史或持久附件索引枚举发现，不通过无限扩大 carry 或上下文窗口解决。
- 手动 `/compact` 会删除原消息行；被删除图片的持久附件索引与 carry 引用继续提供按需恢复，已准入附件不因压缩失去归属。

## 附件隔离

内容寻址负责完整性与去重，不承担授权职责：

- 媒体物理存储可以共享，逻辑访问必须具有明确归属。Session 的导入事实（包括尚未提交的草稿）与该 Session 已持久化的消息记录是仅有的归属来源。
- 不同 Session 默认不能仅凭 sha256 引用对方的附件；跨 Session 复用必须由目标 Session 真实导入同一内容。
- 附件随消息身份准入、重试、撤回、编辑和删除保持归属一致；旧的合法历史附件继续可访问。
- 未提交的暂存归属与媒体宽限期一致：超过宽限期的草稿不再无限期占用存储。
- 该边界是 Session 逻辑隔离，不是操作系统安全隔离；不得把它声称为对同等 OS 用户任意文件读取权限的防御。

## 凭据安全与输入生命周期

凭据安全是 Harness 的一等基础设施，不是独立的安全工作流；安全机制不能以丢失输入或中断自然对话为代价：

- 安全拒绝不能让用户输入无声丢失：文本、附件和已接管的凭据引用必须在拒绝后完整回到可继续编辑的状态。
- 普通输入、运行中追加、Tab 队列、Esc 晋升、编辑撤回、Clarification、Resume 和 Desktop 使用一致的安全准入与恢复契约；Clarification 不是凭据安全例外。
- 文字、附件和凭据引用属于同一条消息身份，一起准入、持久化和恢复，不出现部分投递。
- 客户端展示的脱敏 Mask 是显示内容，不是原始输入：不得作为可召回历史，也不得被再次提交。
- Clarification 投递失败必须以同一 command id 重开原草稿（文字、选项与图片）；空白问题会静默丢弃甚至改变用户已给出的答案。
- 明确拒绝所创建的 capture 必须同步撤销；Vault TTL 只作为无法判定结果时的兜底，未知结果不得销毁运行中 Turn 可能正在使用的凭据。
- 凭据恢复不得创造新的明文持久化路径；跨进程恢复优先使用合法的 SecretRef，失效时诚实提示重新提供。
- ACK 未送达不等于业务未准入；重试必须幂等，不得重复投递或改写已准入的输入。
- 用户应能通过安全通道取得自己合法拥有的凭据（包括 Agent 生成的新凭据），而不必关闭脱敏或把明文写进 transcript。
- Provider 重试必须是可理解的状态（重试次数、原因、等待时间），而不是静默停顿；正常重试不中断用户输入。
- 凭据保护、安全审批和输入连续性共同验收；效率评价必须计入安全机制诱发的重复输入、重复上传和不必要确认，但不得为降低 BCT / SCT 削弱必要的安全接管。

## 恢复、状态真实性与故障韧性

恢复不是独立工作流，而是 Reliability / Continuity 在异常条件下的延续：

- Runtime 是恢复事实的权威来源。崩溃窗口、悬空调用、所有权与终态必须由持久事实推导，客户端只投影。
- 明确未执行的拒绝（恢复门禁、权限、参数、存储失败在准入前）不得发布 `Running`、推进任务所有权或留下 `dispatching` receipt。
- 恢复门禁必须给出真实、可操作的恢复入口：证据必须到达客户端，`/recover` 在本地无证据时向 Runtime 重新读取，Runtime 不可达时给出可重试的真实原因。
- 未确认的外部副作用不得自动重放；已确认或已失效的证据不得被迟到事件或旧快照重新激活。并行部分完成时，已完成事实必须保留，未完成调用必须明确为结果未知。
- 故障诊断必须区分环境/资源分类、可重试性与提交确定性，并关联执行中的操作。只读操作可按证据有界重试；写操作只有在能证明未提交且契约允许时才重试；提交结果未知不得盲目重放。
- 任何可合理恢复的故障都不能让 Session 永久停留在产品自身无法退出的状态（永久 Running、永久 dispatching、无入口的死锁）。

## 宿主已知事实、直接执行与授权隔离

Harness 对确定性事实负责，模型对业务语义负责：

- **Host-Known Facts**：执行结果、cwd、Requirement identity、evidence 状态和 Effect 是否发生由宿主记录；不要求模型重复声明或计算。宿主可以投影已有状态、缺失证据和结构化修复路径，但不得自动改变用户目标、Requirement 实质类型或 target，不得接受未执行操作。
- **Effect Preservation**：一次性操作的成功证据是执行事实本身；后续无关改动不得要求重新执行，也不得把未完成 Effect 自动改成更容易通过的类型。
- **First-Pass Contract Quality**：完成契约评价包括正确接受、正确拒绝、首次成功率、可避免摩擦与恢复成本；schema 通过不等于效率或正确性成立。
- **User Direct Execution**：用户直接执行（`!command`、集成终端）是用户自己的进程，不是 Agent 工具调用；它有独立的授权语义、生命周期和凭据清理，不进入模型上下文。交互式命令运行在 Runtime 持有的 PTY 上，模型请求为 0；输入与终端字节不持久化，只有执行事实（命令、cwd、退出状态）进入会话。
- **Zero Model Execution**：普通用户命令、交互式终端和系统认证不产生模型请求。TUI 与 Desktop 都把 `!command` 路由到用户执行路径；普通命令显示真实输出和退出状态，需要终端的命令绑定到同一个 Runtime PTY。客户端不得把命令改写成消息、工具调用或自然语言计划来“代执行”。
- **Approval Integrity**：一条审批绑定请求 ID、所属 Session、实际 tool call、动作指纹和有效生命周期；只消费一次，跨 Session 的答复被拒绝，旧审批不可重放，已取消、已结算和 Runtime 重启后的请求不会重新激活。审批 authority 不能由模型、客户端名称或描述文本创造；同 UID 非沙箱进程是明确披露的威胁模型边界。
- **Recovery Integrity**：Runtime 崩溃或重启后，没有终态事实的前台执行投影为 `unknown`，不会显示为 Running，也不会自动重放未知外部副作用。macOS 上非 PTY 用户命令由 Runtime 建立的孤儿清理守卫在 Runtime 被 SIGKILL 时终止其进程组；无法建立守卫时命令不得开始。
- **Authorization Isolation**：Runtime 连接权限不等于直接执行授权。Runtime token 是控制面凭据；非 Full 的 Agent 命令不得读取控制目录，TCP 对端不得提交直接执行或终端操作。TCP 也不得创建或切换到 FullAccess（它等价于直接执行），不得自行退役 Runtime。非 Full 的 Agent 命令与文件工具不得写全局 hooks / permissions，文件工具不得读已交付凭据库。无法可靠证明授权的平台必须 fail closed，不能依赖客户端名称、`origin` 或 JSON 字段。同 UID、非 Agent 沙箱进程的残余边界必须如实披露。
- **Conversation Continuity**：追加输入、运行中追加、前台用户执行与 Resume 保持同一 Session 身份。用户自己的命令不得取消在途请求、重建 Goal 或清空 Plan；无法共享会话时必须明确拒绝或排队，不能静默替换原工作。
- **Native Terminal Interaction**：用户应能在 CodeLeveler 内完成系统允许的真实终端交互和认证；交互式 stdin、密码无回显和全屏程序需要真实 PTY，不能用命令名猜测或非 PTY 进程冒充。TUI 与 Desktop 的 `!command` 使用 Runtime 持有的 PTY，把键盘交给前台进程并在退出后恢复工作台/输入框；交互输入与终端字节都是瞬时的，不进入持久状态，另一客户端只能看到执行事实。
- **Sensitive Input Protection**：交互输入不得进入模型、普通 Session DB、日志、Memory 或 Provider 请求；无法可靠辨别敏感内容的交互输出应限制自动持久化和共享。
- **End-to-End Efficiency**：保留 BCT、SCT、VCT、Closeout、Provider 区间、缓存、直接与诱发开销；没有真实基线、样本数和口径的收益标记为估计或 `UNKNOWN`。

## Model Native 红线

Harness 放大模型能力，不替代或限制模型判断：

- 禁止用自然语言关键词或自由文本驱动任务状态、调度、重试、恢复、完成与交付。
- 不新增 Recovery Agent、Failure Classification Agent、重复的生命周期状态机或重复的事实账本来解决已有权威层能解决的问题。
- 不用大量提示词补丁、强制工具调用或无根因的架构重写掩盖设计问题；优先在责任归属处修复不变量。

## 完成声明与业务完成

以下事实必须分别报告，不能互相替代：

| 事实 | 能证明什么 |
| --- | --- |
| 模型完成声明 | 模型自述做了什么。不是证据。 |
| Goal settled | Runtime 的结构化 Goal 契约对模型声明的 requirement 已满足。不能证明原始用户要求被理解或覆盖。 |
| Session completed | Session 到达并持久化了终态。 |
| 声明 requirement 验证 | 模型声明的检查真实通过。 |
| 独立业务验收 | 原始任务的可观察要求被满足，在模型自述与自测之外测量。 |

效率与完成时间必须带证据口径：

- **BCT（Business Completion Time）**：从统一任务起点到最后一次可信的“全部业务要求已满足”证据。最后一次通过的测试可以估算 BCT，但不自动等于精确 BCT；无法追溯时标 `UNKNOWN`。
- **SCT（Session Completion Time）**：从同一起点到持久化的结构化终态。必须与独立业务验收并列报告；`Session completed + 业务 FAIL` 是合法组合。
- **VCT（Verification Confirmation Time）**：从同一起点到独立业务验收确认通过。独立验收可以在任务结束后运行，因此 VCT 可以大于 SCT；VCT 不得当作 BCT。
- **Closeout Overhead**：`SCT - BCT`，只在本任务范围内两者都可信时计算。

效率归因规则：

- BCT 之后的工作不自动等于无效开销。必须区分必要的业务验证、模型自主的额外验证、正常最终回复、Provider 延迟、测试驱动等待与 Harness 诱发的工作。
- 归因至少区分：`HARNESS_DIRECT`（Runtime / Context / Storage 直接耗时）、`HARNESS_INDUCED`（Harness 行为引发的额外模型或工具往返）、`MODEL_REQUIRED` / `MODEL_REDUNDANT`、`TOOL_REQUIRED` / `TOOL_REDUNDANT`、`INTERFACE_FRICTION`、`PROVIDER_LATENCY` / `PROVIDER_RETRY`、`DRIVER_OVERHEAD`、`UNATTRIBUTED`。
- 并行活动分别记录累计耗时、实际 wall time 与关键路径贡献；不得把工具时间与 Provider 时间直接相加当作墙钟时间。
- **Direct Harness Overhead**：Runtime、Context、Storage、序列化与 UI 投影等 Harness 自身处理实际占用的时间，按区间并集或关键路径计算。**Harness-Induced Overhead**：由 Harness 接口、状态契约、错误反馈、证据要求或执行策略引起的额外模型请求、工具操作、验证、Token 与等待；继续区分必要安全守卫、必要证据验证、可避免的接口摩擦、可避免的重复验证、真实产品缺陷、模型自身错误与无法确定的归因。守卫拒绝不自动等于无效开销；扣除 Provider 与工具时间后的残差只能是未归因时间，除非有直接测量，不得全部认定为 Harness 直接开销。
- 工具错误统计必须区分 Schema / 参数错误、安全拒绝、环境失败与普通非零退出；安全拒绝不得混入接口摩擦，也不得被隐藏。**Tool Interface Quality** 按工具记录调用次数、错误次数、Schema / 参数错误率、首调成功率、工具选择错误、证据 / 状态守卫拒绝、环境错误、真实产品缺陷、合法与重复调用、错误恢复所需请求 / Token / 时间；重点观察 `commit_task`、`declare_scope`、`update_goal`、`shell_command`、`run_command`、`read_file`、`apply_patch`。错误最终恢复不证明接口摩擦已消除。
- 模型继续执行不自动意味着模型自身是额外开销的根因。Harness 控制面、证据拒绝、上下文缺陷或工具接口摩擦诱发的请求记为 `HARNESS_INDUCED`。
- 只有存在可复现因果链时才修改 Harness；不得通过强制模型在 BCT 立即结束、固定请求次数上限、自然语言完成判断、删减必要验收或放宽安全约束来降低 SCT。

验收基础设施规则：

- 交付给模型的任务必须是原始任务的完整内容。摘要即使看起来等价，只要丢失验收细节就使对照无效。
- 断言必须接受任何合法实现，不得绑定用户未要求的 helper 名、临时文件名或客户端 CLI 调用。
- 必须检查 Provider 实际收到的 wire schema；Rust 类型或工具注册表本身不能证明模型看到的结构。
- 模型自己的测试属于自测，不是独立验收。
- 属于模型能力边界的剩余失败如实记录；不得用自然语言完成判断器、泄露验收条件或弱化校验来修复。

## 统一验收门禁

| Gate | 范围 |
| --- | --- |
| Gate 0 | 历史改动归集与统一代码集成 |
| Gate A | Runtime 输入生命周期（含图文输入与持久化附件） |
| Gate B | TUI / Desktop 输入投影（含图片预览、投递状态与双端一致性） |
| Gate C | 多消息用户意图 |
| Gate D | Skill Discovery 与安全 |
| Gate E | Goal / Tool Contract |
| Gate F | Runtime Facts / Steer |
| Gate G | Context / Token / Cost |
| Gate H | 并发、持久化与崩溃恢复 |
| Gate I | macOS 真实验收 |
| Gate J | Windows 真实验收 |
| Gate K | D01–D09 真实模型 Dogfood |
| Gate L | 完整回归、安全及兼容 |
| Gate M | D10 Unified Agent Execution Continuity |
| Gate N | 四大产品目标综合验收 |

门禁状态只使用 `PASS`、`PARTIAL`、`FAIL`、`BLOCKED`、`UNVERIFIED`、`N/A`。任何必需门禁未完成，都不得宣称整体 CLOSED。不得通过修改验收标准、缩短范围或用交叉编译代替真实平台运行获得 PASS。

## 判定规则

- **事实优先**：函数返回 `Ok`、状态字段为 `success`、测试名称含 `passed`、日志打印 `completed` 都不构成证据。必须观察目标行为本身。
- **单一真相源**：同一状态、生命周期、计费、配置或完成事实只保留一个权威来源；不用同步逻辑弥补重复状态。
- **责任归属处修复**：先定位根因，再在持有该不变量的层修复；fallback 只用于契约规定或语义等价的路径。
- **禁止自由文本驱动控制流**：调度、工具调用、重试、暂停、恢复、停止、Goal 完成和最终交付只依据明确协议、类型化状态、事件、执行结果、验证证据和安全边界。约定的命令语法和结构化解析按各自协议处理。
- **已退役能力标记 N/A**：不因为历史分支或报告存在相关代码就重新引入。
- **证据与构建身份绑定**：验收必须对应可追溯的 Commit 和明确构建产物；源码、测试结果和二进制身份不一致时，结论标为未验证。

## 相关文档

- 开发流程、授权与验证范围：[AGENTS.md](../AGENTS.md)
- 发布流程与外部实验室门禁：[CONTRIBUTING.zh-CN.md](../CONTRIBUTING.zh-CN.md)
- 使用、能力与配置：[USAGE.zh-CN.md](USAGE.zh-CN.md)
- 跨会话记忆：[MEMORY.zh-CN.md](MEMORY.zh-CN.md)
- 安全与权限边界：[SECURITY.md](../SECURITY.md)
