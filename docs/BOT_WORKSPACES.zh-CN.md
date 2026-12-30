# Bot 跨项目使用

[English](BOT_WORKSPACES.md) · [文档](README.zh-CN.md)

Bot 是长期存在的助手身份（`<home>/bots/bots.db`、`bots/<id>/SOUL.md`、MindSpace principal `bot:<id>`）。项目是一次对话、任务或自动化所选择的执行上下文，而不是 Bot 的归属属性。

## 身份与默认项目

- 创建 Bot 不需要项目。`default_workspace` 只是新会话的可选预选值，不授予项目权限，也不会修改已有会话、任务、Worker、规则或授权；可随时设置、替换或清除。
- 归档或删除 Bot 会检查所有已知运行时存储中的运行中会话、待处理交互与活动工作。历史记录与用户文件保留，只清除各存储中的 Bot 身份关联。
- Group 同样拥有全局身份；协作发生在绑定一个项目或无项目上下文的 **GroupConversation** 中，成员会话、消息、任务、委派与预算相互隔离。

## 执行上下文

| 上下文 | 所在 Runtime | 说明 |
| --- | --- | --- |
| 项目 | 对应项目的 Host | 创建会话时由显式项目或 Bot 默认项目解析 |
| 无项目 | 无项目 Host | 一等执行上下文；不回退到 HOME、cwd 或虚假工作区 |
| Managed 会话工作目录 | 无项目 Host | 用户显式选择基础目录，每个会话独立目录，不成为正式项目 |

已有会话始终按自身持久化上下文恢复。切换项目会创建或恢复该项目的独立会话，不会改写原会话。Desktop 在每个客户端的 Bot 最近会话中记录导航位置；Bot 对话的项目选择器显示真实范围（无项目、项目或会话工作目录），可切换范围、在当前范围新建对话、查看历史或选择本地目录。

## 能力与权限

- **Agent 能力一致性：** Bot 与普通 Agent 共用同一套 Tool Registry、能力发现与激活、Skills、MCP、Browser、Computer Use、Native Actions、Web、代码智能、Memory、MindSpace、Subagent 和审批/沙箱机制。Bot 配置只保留 `model`、可选 `default_workspace` 与 `permission_mode`（`request_approval` 默认 / `assisted` / `full_access`），不再有独立的工具、Skills、MCP 或知识读写目录白名单。
- 同一执行上下文中，普通 Agent 可发现和执行的能力对 Bot 同等可用；项目级 Skills、MCP、Instructions 与知识只作用于该项目，不会带入其他项目或无项目上下文。Bot 的 `/remember`、自动捕获与知识贡献统一使用 MindSpace Vault Markdown 权威：记忆只写入 Bot 自己的 `06-Memory/Bots/<bot-id>/…`（或 `Bot×Project`）作用域，共享知识保持在同一绑定 Space 可用，修订来源保留 `bot:<id>` 主体用于审计；没有 Bot 专属记忆引擎或旧记忆回退存储。
- Worker 保留真实执行约束：不获得 Task/Worker/Group 编排管理工具，只读 Worker 仍限定在只读工具子集，权限上限取 Bot、接收者与创建快照的最小值并随收窄即时生效；Group 成员能力投影反映当前执行上下文的真实有效工具。Automation 仍按独立规则、固定目标、显式无人值守授权、预算与指纹运行；权限扩大不会自动继承已有授权，名称或默认项目变化不会使授权失效。
- 旧 Bot 数据库（包括带旧能力白名单字段的版本）不会迁移或自动放宽权限，Runtime 明确拒绝并保留原文件。

## 任务、Worker 与自动化

- 无项目对话只暴露不依赖工作区的普通 Agent 工具；文件、Shell、Git、项目 Skills 与项目 MCP 不可用，Full Access 也不例外。Full Access 跳过审批与沙箱限制，但不会凭空创建执行根目录。
- Task 在创建时固定执行目标（显式项目、已验证绑定会话的上下文，或显式无项目）。Worker 从 Task 目标派生工作区；无项目 Task 在创建 Worker、会话或模型请求之前即明确拒绝。
- 模型只能在当前执行目标内列出、查看和操作任务及其 Worker。群组任务还受所属会话限制。Worker 结果只唤醒与任务目标和来源相符的会话。用户仍可在全局目录查看跨项目任务。
- 自动化规则创建时固定执行目标（项目或 `projectless`），复用现有 Scheduler。修改 Bot 默认项目不会改变规则目标或使其授权失效；更换目标需要新规则和新授权。

## 恢复工作与复核自动化授权

历史记录和待处理操作由来源库与会话共同标识。遇到同号会话时，从原项目或原托管目录打开对应历史。只有归属 Runtime 中仍在等待的审批才能生效。权限收窄后，请复核新请求再批准。

续授无人值守权限前，请核对固定目标、生效的权限规则、可信定义、Skills、MCP 工具和知识访问策略。授权范围变化后，旧授权不能自动覆盖新增能力。定时规则需要显式续授。事件规则需要复核更新后的规则并显式启用。

无人值守规则还会绑定已启用 Skill 的 `scripts/` 内文件的相对路径、内容和 Unix 执行位。即使 `leveler trust show` 显示指令未变，也需单独复核脚本变更。[Skill 信任](../SECURITY.md#skill-packages-are-content-bound)覆盖指令和参考资料。执行脚本仍需经过工具授权。宿主对全部脚本目录合计检查最多 512 项（含嵌套目录）和 32 MiB 内容。符号链接、不可读文件或超限会阻止无人值守执行。可停用不需要的 Skill 或修复包后重新授权。这些限制仅用于无人值守授权。

自动化可在 Worker 返回后继续委派。宿主按 Worker 和尝试次数归集新结果。新尝试可以产生新反馈，重复通知不能让任务结单。对于委派任务，请同时检查根任务的可信验收记录、运行预算与结算结果。重启后仍无法确认的执行结果可能需要人工复核。

## 客户端

```bash
leveler bot create "助手"                        # 默认无项目
leveler bot create "审查助手" --project /path/to/repo
leveler bot update "助手" --clear-default-workspace
leveler bot chat "助手" --no-project
leveler bot chat "助手" --project /path/to/repo
leveler bot chat "助手" --managed-base /path/to/base
leveler bot task create "助手" "思考" --no-project
leveler bot automation create ... --no-project
leveler tui --no-workspace                       # TUI 连接无项目 Host
```

TUI 默认按启动布局连接项目 Host（`--repo` 或当前目录），`--no-workspace` 连接无项目 Host。普通 Coding 会话与项目不受影响。

## 旧数据

工作区解耦之前创建的 Bot 数据库**不会原地迁移**。Runtime 会拒绝对它的 Bot 操作并给出明确诊断，原文件保持不变；普通 Chat、项目与会话仍可使用。请使用新的隔离 `LEVELER_HOME` 使用新 Bot 模型。
