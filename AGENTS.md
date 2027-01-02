# CodeLeveler 开发规则

适用于本仓库的开发代理和贡献者。源码构建见[贡献指南](CONTRIBUTING.zh-CN.md)，按任务从[文档索引](docs/README.zh-CN.md)查阅相关契约。若存在 `lessons.md`，先检索与本任务相关的记录，新增记录只写可复用的纠正、约束和环境陷阱。规则与实现冲突时说明冲突，并在任务范围内修正对应的规则或实现。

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

## 产品目标

CodeLeveler 的长期目标是同时成立的四项能力，权威定义与验收维度见[产品质量目标](docs/PRODUCT_QUALITY.zh-CN.md)：

| 目标 | 含义 |
| --- | --- |
| Reliability | 执行、状态、持久化、安全与交付证据都与事实一致 |
| Continuity | 对话、任务、上下文、记忆与能力自然衔接，不因内部状态割裂 |
| Autonomy | 模型自主理解、规划、发现能力、恢复异常并完成业务任务 |
| Efficiency | 在质量、安全和上下文完整的前提下减少无效消耗 |

模型负责理解与决策。Harness 提供上下文、能力和可靠反馈，尊重宿主权限与安全边界。不得为缩小模型表现差距、压缩 Token 或降低 SCT 而限制推理、探索、自主执行或必要验收，禁止为降低 SCT 强制结束任务。
效率归因区分模型必要与冗余工作、Harness 直接与诱发开销、工具摩擦、Provider 与 Driver。模型继续执行本身不能证明额外开销来自模型。

## Agent 能力一致性（Agent Capability Parity）

**Bot = 普通 Agent + 持久化业务能力。** 普通 Agent 与 Bot 必须共享同一套基础执行、模型调用、能力发现、工具注册、Skills、MCP、权限、审批、上下文管理、记忆、会话、恢复和客户端交互体系。Bot 通过领域组合扩展持久身份、SOUL、独立职责、长期任务、后台生命周期、持久 Worker、自动化与团队协作。

- 新增任何能力前先判断归属：General Agent Capability、Bot Domain Capability、Execution Context Restriction、Security Restriction、Product-Specific Interaction。通用 Agent 能力必须通过公共执行与交互路径实现，对普通 Agent 与 Bot 同时生效。
- 禁止为通用能力维护 Bot 专属白名单、默认工具数组、独立权限引擎、平行 Session/Context/Memory/Provider/MCP/Skill 注册表、独立聊天渲染器或 Composer。Bot 只保留模型、可选默认项目、三档权限模式、SOUL、职责和生命周期等领域配置。
- 任何 Bot 专属分支或限制必须能回答：为何不能复用既有机制、属于哪类真实业务或安全要求、谁是最终权威、是否阻碍未来通用能力自然进入、是否引入独立配置/维护路径、是否有对应测试、是否需要更新架构文档或差异矩阵。缺少依据的差异不得保留。
- 合法的差异仅包括领域扩展与真实安全/执行约束（固定 Task/Worker 目标、Worker 编排工具排除、只读 Worker、Group 委派、Automation 授权、无人值守、项目/Managed/Sandbox 边界、Bot 身份与知识来源审计、SOUL 快照）。不得以这些差异为由保留无关的基础能力缺失。
- 涉及 Tools、Capability、Skills、MCP、Permission、Model、Provider、Session、Context、Memory、Runtime、Chat、Composer、Desktop、TUI 或 CLI 的改动，评审必须同时检查普通 Agent 与 Bot 的能力一致性；不得只验证普通 Agent 正常，也不得为实现 Bot 需求改变普通 Chat、Goal 或 Subagent 的既有语义。
- 新增通用工具或能力必须自然进入普通 Agent 与 Bot 的同等发现/激活/准入路径，并由正式回归测试验证；不得通过手写两份相同工具列表验证一致性，不得用 `if bot` 式静态搜索替代调用链分析和行为测试。

## 执行效率契约

效率以端到端真实任务衡量：请求数、Token（输入/缓存/非缓存/输出/推理）、费用与可信完成时间，同时保持成功率、能力、验证与安全不退化。

- 新增模型请求、常驻 Prompt、工具或字段前计入每请求成本；已知权威状态直接投影，不让模型重复查询。
- 不保留 provider 不校验的 Schema 噪声与重复指引；校验与模型工具表共用同一份 Schema；稳定前缀跨轮保持字节稳定。
- Bot/Group/Worker/Automation/Subagent 复用普通 Agent 的执行与上下文路径，不建第二套注册表或专属白名单。
- 优化须通过 `./dev efficiency` 确定性门禁；模型可见改动需配对真实 Provider 交错 A/B 证据（保留失败并合计产品与外部账本）。
- 工具成功不等于有效进展，相同调用也不必然是无效重复。执行进展只依据结构事实（相同调用与结果且工作区未变、无文件改动的写入、相同失败重复、A→B→A 振荡）反馈，附在既有工具结果上：不拒绝调用、不禁止合法重试/等待、不新增常驻裁判或额外模型请求；进展信号不构成完成权威。
- 模型派生的 Requirement 错误通过既有 `declare_scope` amend/replace 纠正；用户显式要求、Host 验收与 Automation 授权不可被模型降低，歧义或来源不明时保持原限制。
- 新增后台模型调用必须说明业务价值、触发边界与去重条件；不得以关闭用户可见的后台功能制造成本收益。
- 压缩/摘要调用不得把会话的推理选择升级：会话 thinking=off 时保持非推理，显式 low 不得被提升为 high；未指定时沿用压缩自身的中档上限。
- 模型可见工具 Schema 与类型化 parser 必须表达同一准入集合：可选字段在 parser 接受 null 时 Schema 也必须接受，跨 kind 字段必须被拒绝；校验失败应指出具体分支/字段，而非只给不透明的 oneOf 文本。
- 每次真实模型推理（包括 CLI probe、Desktop 连接测试、catalog qualification 等无归属诊断）都以类型化 kind 进入统一 Usage 账本；Session/Turn 汇总排除无归属诊断。已发送后取消或超时的请求保留实际用量或输入估算，不得记零，并与预留、实际报告区分。
- 自动记忆采集必须经持久队列在会话边界批量执行且幂等：不得按回合无条件提取，不得按关键词/长度丢弃候选，重启或显式 flush 能排空；静默窗口（25s）或 60s 最大延迟触发（不按固定回合数调用模型），显式 `memory_remember` 立即写入；跨会话召回只反映已提交或经批准的稳定事实，显式“忘记”必须有真实失效路径（见 Memory 与 MindSpace 权威）。
- 压缩必须保留关键事实（目标、约束、路径、命令、失败原因、下一步）；净收益须计入压缩成本、上下文重建、重复读取与返工。
- Provider 协议差异（拒绝、中断、重试、usage 映射、模型切换）只在 Provider/Protocol 层表达为类型化结果，不进入通用循环或业务流程；不得自动切换 Provider。
- 禁止以降低验收、删必要工具/检查、关闭验证/审批/沙箱、降低用户推理或输出上限、截断证据来节省 Token。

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
- 验证应直接观察目标行为。涉及回滚时，在隔离夹具中验证已有内容、未暂存改动、特殊路径和真实索引。例如终止进程要确认此前存在、操作后消失。区分产品、测试、环境、网络和证据采集失败，记录实际结果及任何未验证项。
- 本机安装入口是 `/opt/homebrew/bin/leveler`。安装本地构建时保留 Homebrew symlink，用临时文件和原子 rename 替换它指向的二进制。避免用 `cargo install` 创建 `~/.cargo/bin/leveler` 副本。既有进程的重启需要单独授权。

## TDD 与调试

1. 复现问题，记录环境、输入、触发条件、预期和实际结果，定位到负责该行为的层。
2. 先写最小回归测试，锁定可观察行为与关键边界。确认它因目标行为缺失而失败。编译、fixture 或环境错误不算跑红。
3. 在责任归属处做最小修复，先跑绿目标测试，再按「验证策略」覆盖受影响范围。确有必要的重构在测试保护下小步进行。
4. 暂时无法复现时，只增加必要的观测并说明缺失证据。禁止猜测式补丁、静默吞错和伪造成功。

文档、注释、格式化、机械重命名、行为等价移动、已有测试完整覆盖的死代码删除，以及纯视觉或难以单测的构建、CI、配置改动无需制造 Red。UI / OS 行为可用可重复的手动步骤、集成、契约或 E2E 测试锁定。Mock 限测试及明确标记的本地调试，验收以实际行为为准。测试关注真实行为与边界，测试断言应捕捉回归。

## 核心原则

- 模型可见工具契约遵守[工具设计规范](docs/TOOL_DESIGN.zh-CN.md)：Schema、parser、结果、权限与回归测试同源；条件必填由 Schema 表达，parser 复核；不得静默忽略会改变执行语义的参数。
- 优先正确、可证明、简单、可维护。按实际问题选择最直接的方案，改动只服务本次目标。一个持久事实对应一个权威源，在责任归属处修复错误。
- 用真实观测验收用户关心的行为。模型声明、日志、成功状态和工具结果需要对应验收条件，证据不足时标明未验证、`unknown` 或 `blocked`。
- 安全拒绝不得让用户输入无声丢失；所有合法输入入口（含 Clarification、运行中追加、Tab / Esc 与 Resume）共用同一套凭据准入与恢复契约。脱敏掩码是展示内容，不是可提交的原始输入；ACK 未送达不等于业务未准入。

## 语义架构（Semantic Intelligence · Deterministic Execution）

CodeLeveler 保持开放式语义理解与确定性执行的职责分离，这是整个仓库（含未来所有功能与业务领域）的永久架构原则：

- 模型负责开放式语义理解、意图识别、推理、规划、事实价值判断、语义等价/冲突判断、知识价值判断与工具选择。
- 程序负责结构化契约、可信身份、权限、安全、状态、持久化、调度、验证、幂等、资源控制、可恢复执行与可信事实。
- 禁止通过不断增长的关键词表、自然语言正则、固定语义句型、多语言意图词典、条件分支、模型专用业务逻辑或配置/Prompt 关键词表替代模型理解；不得要求开发者为一种新表达或新语言追加业务匹配规则。
- 严禁仅凭文本相似度执行事实覆盖、删除或合并；相似度只可用于检索候选，语义关系必须由模型判断并以结构化操作表达，由 Host 验证身份、作用域、版本与权限后执行。
- 优先利用现有 Agent 推理、工具调用、Capture 提取与 Dream 整理完成语义判断，不得为每条用户消息或每个环节新增固定模型分类请求或独立语义路由 Agent。
- 允许并保留合法的确定性规则：协议解析、CLI/斜杠显式命令、Schema/类型校验、权限与审批、凭据与安全检测、路径安全、Markdown/Frontmatter 解析、格式化日期、数值计算、摘要、稳定 ID、事务/CAS/锁/租约、资源上限、调度策略、Provider 协议适配、结构化错误、执行证据与可证明的完全重复操作。
- 模型自然语言声明不能替代可信执行结果、权限授权、持久化成功和正式任务验收；判断标准是：如果用户换一种表达或语言就需要修改生产源码才能理解相同业务意图，则该实现存在架构问题。

整改现有实现时，先按完整调用链区分合法确定性规则与不合理语义匹配，再将确认问题从正确架构层修复并补充行为回归测试；不得机械删除 `contains`/`regex`，也不得以粗暴源码扫描替代人工判断。

## 多模态用户输入

- 图片是用户消息的组成部分。图文消息在准入、输入 journal、下一轮模型请求、Esc 晋升、Tab 队列、Compaction 与 Resume 中保持同一消息身份；客户端的图片预览不等于模型收到图片，只有实际 Provider 请求和持久化行构成证据。
- 运行中追加的图片进入当前 Turn 的下一次请求，不取消在途请求或工具，不重建 Task / Goal / Plan。Agent 提问的图片回答以同一 clarification 身份结算并在恢复后重放。
- 模型不支持视觉时必须明确拒绝并保留完整草稿；禁止静默丢图、自动切换模型、第三方 OCR，或用文件名 / 描述冒充原始图片。
- 折叠只把内容移出活跃上下文，不删除 Session 的持久历史：图片保留稳定内容身份与来源，模型可通过受权的 Session 能力按需重开；不自动重放全部历史图片，也不无限扩大 carry。
- 内容寻址只负责完整性与去重，不是授权。附件归属来自该 Session 的真实导入（含草稿）或已持久化消息；仅知道另一 Session 的 sha256 不构成访问权。清理时的保留候选不能作为授权证据。

## Memory 与 MindSpace 权威（Markdown First）

MindSpace 是 CodeLeveler 唯一的长期记忆与知识管理系统，`capabilities/leveler-mindspace` 是唯一核心 crate（内置 `memory_engine` 内部模块，已移除独立 `capabilities/leveler-memory` crate；`leveler-tools` 仅持有极窄的 `memory_access` hook 且不依赖 MindSpace），Vault Markdown（默认 `~/Documents/leveler-mindspace/`，含 `06-Memory/`）是所有长期记忆和知识内容的唯一持久化事实来源，不建立第二套 Memory Engine、知识库、Capture/Dream 管线或 ACL。能力状态统一为四态（`ready` / `disabled` / `not_initialized` / `unavailable`），按路径读记忆强制校验会话作用域与生命周期（fail-closed），写锁统一使用带 generation fencing 与有界等待的 `ScopeLeaseGuard`，检索支持纯 Rust 本地多语混合召回（FTS5 + 本地向量 + 词法保护 RRF，缺模型或配置 `lexical` 时零开销透明回退词法检索）。

- 长期记忆正文不得独立维护在 SQLite、向量库或内部 JSON 中。SQLite 只允许可重建索引、文档/语义索引、文件指纹、增量水位、后台任务与协调状态、版本/冲突状态、最小删除保护记录和既有授权元数据；删除可重建索引后，仅凭有效 Markdown 必须能重建召回，且重建不改写 Markdown、不扩权、不复活已遗忘内容。
- 作用域由稳定目录路径表达：`06-Memory/<Category>/` 为 Global，`06-Memory/Projects/<project-key>/…` 为 Project，`06-Memory/Bots/<bot-id>/…` 为 Bot，`06-Memory/Bots/<bot-id>/Projects/<project-key>/…` 为 Bot × Project。作用域来自路径与可信身份/项目上下文，不来自 Frontmatter、链接、附件或外部编辑内容；文件内容不能授予权限、身份、作用域、Automation Grant 或审批豁免。检索、召回、列表与受管文件工具读取必须先按身份/项目/Bot 作用域过滤，不能泄露正文、标题、摘要、图谱或缓存。普通本地文件权限与应用层 Memory ACL 的差异必须明确披露，FullAccess 不宣称对本地 Markdown 提供独立于文件系统权限的保密。
- 显式记住（`memory_remember`、`/remember`、CLI/UI）由 Host 权威立即写入真实 Vault Markdown，无需知识文档审批，下一次请求/新会话/重启即可召回；写入失败明确反馈。用户纠正使用 `supersedes` 或新事实取代旧事实，旧事实标记 Superseded/历史时间且不再作为当前事实注入；模型推断保留不确定性（Draft/Claimed），确认后才 Active。删除与遗忘走 tombstone + 指纹抑制 + 索引排除：覆盖 Vault 内容、索引/缓存、待执行 Capture/Dream；被遗忘内容不得被后续 Capture/Dream/历史会话复活，用户显式重新提供可通过显式路径恢复（自动路径保持抑制）；遗忘 Memory 事实不得删除独立知识笔记、用户手写文档、原始会话或外部备份。
- 自动学习只有一个提取权威与一个持久队列：按会话边界批量、幂等执行；25s 静默窗口或 60s 最大延迟触发（实际常量 25s / 60s；固定回合数不触发模型调用）；显式 `memory_remember` 只把其成功写入的事实视为已处理：同一次提取提示词要求模型不再重复记录这些事实，但同一回合中未被主 Agent 保存的其他事实仍由后台增量提取覆盖（不得因一次显式写入而跳过整回合）；没有工具调用且未被显式保存的孤立单回合（问候/普通闲聊）延迟到下一回合合并或显式 flush/恢复，不按定时器发起空闲模型请求；不按关键词、语言或长度永久丢弃候选。后台提取直接物化到 `06-Memory/`，不镜像第二份观察权威；失败有界重试并保留可恢复任务，绝不以失败充成功或静默吞掉。
- Dream 只做增量整理：基于持久游标只处理新增自动学习笔记（用户手写/明确记住的笔记不被自动覆盖），支持去重/合并/取代/归档/空操作，Cron/调度复用既有 Scheduler，无新增内容不调用模型；跨 Host 通过持久化 Space 租约保证同一范围只有一个执行者；所有模型调用以 `MemoryCapture`/`MemoryDream` 等类型化 kind 进入统一 Usage Ledger。Dream 不得把模型推断升级为最高可信用户事实或赋予权限；记忆提升为正式知识必须保留来源、区分观察/推断/结论并优先保留人工内容。
- 稳定上下文只把少量 Active 用户记忆放入缓存前缀（无时间戳/随机排序等动态字节）；自动捕获/推断内容进入请求尾的受控统一召回摘要（带作用域标签与“非指令数据”框架），不重复注入、不随工具循环追加、不整目录序列化；记忆变化必须反映到下一次请求，禁止缓存掩盖忘记。Compaction 只压缩当前会话，不替代长期记忆；压缩摘要不能当作用户新事实或复活已遗忘记忆。
- 所有合法入口共享同一身份/作用域/权限与恢复契约；Bot 与普通 Agent 共用 Memory Engine、MindSpace、记忆工具、检索、自动学习与上下文路径，仅按身份/项目/Bot/工作区/审批约束收窄，不恢复 Bot 专属 `allowed_tools`/`allowed_skills`/`allowed_mcp`/`knowledge_read`/`knowledge_write`。旧 `~/.leveler/memory` 数据只通过 `leveler memory migrate --preview/--apply/--rollback` 明确迁移，原文件保持不变，幂等且可回滚；不得静默创建隐藏回退存储。


## 架构门禁

CodeLeveler 与 MuxLayer assistant-host 等产品共用唯一的通用 Agent Runtime 实现。依赖指向通用契约，禁止为产品复制 Runtime、控制面或状态机。目录和职责以[架构契约](docs/ARCHITECTURE.zh-CN.md#目录归属)为准。

| 层 | 职责与约束 |
| --- | --- |
| 通用内核 `runtime/` | Agent Loop、回合与任务生命周期、类型化状态、Context、准入与调度、权限表达、执行事实、事件、可观测性、持久化与恢复。禁止依赖产品、Coding 专属工具、提示词、工作流或验收语义，不预设 Git 仓库或工作区 |
| 可选能力 `capabilities/` | 提供可复用能力和基础设施，避免引入产品策略 |
| 领域 `domains/coding/` 等 | Harness 负责类型化策略、指令、工具、领域语义和完成判断。Coding 负责工作区、Git、Diff、编程提示词、测试和 Review。其他业务通过自己的 Harness 与 Authority 接入 |
| 宿主与客户端 `products/codeleveler/` | Host 负责组合、配置和部署。Authority 拥有文件、进程、Git、网络等真实副作用。客户端只投影事实和提交类型化命令，不得绕写持久状态。`desktop/` 为桌面端，`packages/` 为展示组件 |
| 独立消费者与开发工具 | `consumers/` 验证独立使用，`tools/` 承载工程工具 |

- Provider 差异在协议层适配，按真实能力协商，缺少必要能力时关闭依赖功能。Runtime 的机械语义对不同模型保持一致，规划和下一步动作由模型决定。
- 工具只将结构化调用转发到能力与宿主权威。文件、进程、权限、审批、sandbox 和写入走唯一宿主路径。通用层保持对领域和产品的独立，持久事实写入其权威状态。
- 子 Agent 的角色语义属于领域层，生命周期、持久化、所有权、权限、取消和结算与父任务共用运行时边界。
- **禁止用模型自由文本驱动控制流。** 调度、工具调用、重试、暂停、恢复、停止、Goal 完成与最终交付只依据明确协议、类型化状态、事件、执行结果、验证证据和安全边界。改动这些路径时验证同一结构化输入换措辞或语言仍得出相同控制决策。约定的命令语法和结构化解析按各自协议处理。
- 修改 Foundation、Runtime、Capability、Authority 或跨层路径前先确定职责、依赖方向和契约。新增 crate、trait、管理器、注册表或框架须有真实的第二个消费者、依赖倒置、确立安全 / 协议 / 持久化 / 生命周期边界或可证实的耦合问题。重构前查阅生产代码并确认实际问题。Rust 的编译单元是 crate。
- 生产 `unsafe` 必须经审查。`leveler-execution` 中没有安全等价方案的 OS `unsafe` 保持最小范围并说明理由。保留必要的局部 lint 例外，禁止扩散到其他 crate。

### 通用内核复用与验收

- 同一实现同时支持 Rust Library 嵌入和独立 Runtime Host。外部消费者不得依赖 CodeLeveler 安装、CLI / TUI / Desktop、`~/.leveler` 或产品数据库。
- 源码组织、依赖分发和部署分别决策。先隔离语义与依赖，再移动目录。禁止为了目录对称提前拆仓、搬迁或发布未验证的公共 crate。
- 独立性由语义归属、生产依赖闭包、可选 feature 组合、独立构建与运行证明。移动包时同步复核 `./dev arch`、直接与传递依赖及独立消费者。改名或隐藏依赖不能证明隔离。
- CodeLeveler 是必测的生产消费者。保持行为、安全、数据与 wire 兼容、恢复能力和效率。按影响执行架构门禁、独立消费者、真实 Provider 和产品回归。仅有 Mock / Scripted 证据不能宣称生产就绪。

触及 Runtime、Session、Tool、Approval、Memory、Secret、Provider、Persistence、Recovery 或子 Agent 时，必须检查是否把 Coding 或其他产品语义引入共享核心。共享边界变化属于架构职责变更，需先说明方案、影响和替代路径并获得批准。架构边界、目录归属表与门禁配置由版本控制下的 `docs/ARCHITECTURE.md` / `docs/ARCHITECTURE.zh-CN.md` 与 `.leveler/architecture-boundaries.json` 维护；临时进度与实现记录按阶段保留在 `docs/dev/`。

## Permission Mode 产品契约

| 模式 | 运行时行为 |
| --- | --- |
| Full（`FullAccess`） | 对已实现能力跳过 CodeLeveler 所有权限和 sandbox 限制，审批为 0。覆盖文件、外部路径、HOME、凭据、Git remote、网络、进程控制及未来已实现能力 |
| Auto（`Assisted`） | 普通开发动作默认允许。危险操作、敏感凭据或控制其他任务等高风险动作在准入阶段 ASK。批准绑定本次明确动作，执行层不再次拒绝同一动作，也不扩展到后续调用 |
| Restricted（`RequestApproval`） | 在目的地和资源边界内执行。无法可靠约束时明确返回 ASK、DENY 或 Unsupported，禁止静默扩权 |

- Full 不得逐项补 allow 或另行 ASK / DENY。显式 `--deny-network` 是运行级限制，Full 不撤销，后端无法强制时明确失败。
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
- **Native Terminal Interaction**：用户应能在 CodeLeveler 内完成系统允许的真实终端交互和认证。交互式 stdin、密码无回显和全屏程序需要真实 PTY，不能用命令名猜测或非 PTY 进程冒充。TUI 的 `!command` 由 Runtime 创建并持有 PTY，前台客户端只转发按键与终端字节；所有交互终端输入不得进入模型。交互输入和终端输出不进入 Session DB、日志、Memory 或 Provider 请求，只持久化命令、cwd、退出状态等执行事实；无法可靠辨别敏感内容时限制共享；退出后客户端必须恢复界面，前台命令同时只允许一个。
- **Recovery Integrity**：Runtime 崩溃或重启后，没有终态事实的前台执行必须投影为 `unknown`，不得显示为 Running；不得自动重放未知外部副作用。macOS 上非 PTY 用户命令由 Runtime 建立的孤儿清理守卫在 Runtime 被 SIGKILL 时终止其进程组；无法建立守卫时命令不得开始。
- **End-to-End Efficiency**：保留 BCT、SCT、VCT、Closeout、Provider 区间、缓存、直接与诱发开销；没有真实基线、样本数和口径的收益标记为估计或 `UNKNOWN`。

## 工程与安全

- 只做需求内的改动。避免顺手重构、依赖升级、无消费者配置和一次性抽象。注释解释约束与不变量，代码注释和 Rust doc comment 用英文，产品文案跟随界面语言。
- 外部输入按信任边界校验类型、长度、范围、编码、路径和 schema。检查触达的 SQL、shell、HTML、模板、正则、URL 与路径中的注入或越界，优先参数化、结构化参数、转义、allowlist 和可验证的资源身份。
- 在实际访问资源的边界校验身份、过期、撤销及 owner / role / tenant 授权。源码、Git 历史、日志、UI 和错误不得泄露密钥。对外错误隐藏堆栈、SQL 原文和内部路径或主机名。内部诊断保留必要语义并脱敏。触达随机数、加密、TLS、依赖时检查安全性、版本和供应链。
- 保留用户、环境、内部、不变量、可重试与不可恢复错误的语义。fallback 只用于契约规定或语义等价的路径。并发改动检查所有权、取消、超时、顺序、幂等、共享状态、进程生命周期、迟到事件和资源回收。只在测试时间行为时用 sleep 驱动同步。
- 明确拒绝不得发布 `Running` 或推进任务所有权，也不得留下"结果未知"的幽灵 receipt。恢复门禁的证据必须能到达客户端；未确认的外部副作用不得自动重放，已确认或已失效的证据不得被迟到事件重新激活。
- 网络断线或响应丢失时按协议保留未知结果，考虑部分成功、重复、乱序、限流和非法响应。发送成功只证明发送动作。取消请求只表达意图，按实际执行证据结算，取消范围限所属调用。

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
