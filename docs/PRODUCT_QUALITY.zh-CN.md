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
- **Closeout Overhead**：`SCT - BCT`，只在本任务范围内两者都可信时计算。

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
