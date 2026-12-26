# 交互契约（UI ↔ 权威）

原则：客户端只投影权威快照并提交带版本/幂等键的 typed command。本文是 R4-2/R4-3 的实现契约；原型只模拟这些命令的结果，不代表已接通。

## 1. 命令与权威

| 用户动作 | 权威命令（现有/规划） | 关键校验 | 成功后 UI |
| --- | --- | --- | --- |
| 列出/查看 Bot | `ManageBots` → `BotRequest::List/Get` | trusted-local；workspace 可访问性由 `accessible_here` 表达 | 显示真实快照；不可访问禁用写操作并说明 |
| 创建 Bot | `BotRequest::Create` + `request_id` | 名称/职责/SOUL 边界；配置合法；默认安全权限 | 等 Host 返回新 Bot 再选中，不乐观插入 |
| 编辑基本配置 | `BotRequest::Update` + `config_version` | CAS；workspace 存在；模型在 Provider Catalog；权限模式合法 | 用返回的快照替换；冲突展示当前版本 |
| 编辑 SOUL | `BotRequest::SetSoul` + `soul_version` / `soul_sha256` | CAS；大小/空内容；完整性 | 显示新版本；运行中 Turn 保持冻结快照 |
| 暂停 Bot | `BotRequest::Pause { cancel_active }` | 明确选择是否取消活动工作；trusted-local | Header/列表显示 Paused；新工作被拒绝；不自动重放 |
| 恢复 Bot | `BotRequest::Resume` | trusted-local；workspace/政策可验证 | 状态 Active；按新快照刷新 |
| 删除 Bot | `BotRequest::Delete` | 有活跃 Worker/Run 时 Host 拒绝；不删 workspace | 成功后回列表；不静默删文件 |
| 开始/进入 Chat | `BotRequest::OpenChat { session_id?, new_session }` | Bot 可访问；`AccessibleHere`；session 属于该 Bot | 打开真实主会话；不把 Worker/Run 设为 Home |
| 查看 Worker/Run 会话 | 复用现有 session open/snapshot（不新建 Bot 会话） | session_id 属于当前 Bot/Worker/Run 关联 | Chat 显示上下文横幅；返回原对象 |
| 创建任务 | `BotRequest::TaskCreate` + `request_id`（规划新增 `session_id`） | 标题/验收边界；workspace 仅 trusted-local；模型不能设 | 新 Planned Task；不自动标 Working |
| 开始/继续任务 | `TaskStart`；Waiting/NeedsUser 的“继续处理”进入会话上下文，不伪造状态 | 版本 CAS；状态合法 | 状态/草稿按权威 |
| 取消任务 | `TaskCancel` + 原因 + 版本 | 会请求取消关联活跃 Worker；终态需真实结算 | 先 Cancelling，全部结算后 Cancelled |
| 任务人工验收 | `TaskComplete { user_acceptance: true, evidence }` | 仅 trusted-local 人类；`user_acceptance` 必须显式勾选；结构化检查/证据通过 | Done + completion 记录；按钮不可由模型触发 |
| 任务模型完成 | `TaskComplete { evidence, session_id? }` | Bot actor；active Worker/审批阻塞；`WorkspaceFile` 绑定主会话与 workspace；拒绝无证据 | Done 仅在有 Host 可验证证据时 |
| 创建 Worker | `WorkerCreate` + `request_id` | task 属于 Bot；并发 4/4/8；workspace 隔离；仅人类可选外部目录/Shared | 显示 Preparing/Running；不自动 merge |
| Worker 继续/取消/接管/释放 | `WorkerContinue/Cancel/Takeover` + `request_id`/版本 | 用户接管仅 trusted-local；Bot 对已接管 Worker 被拒绝；自动化归因 Worker 的用户 continue 触发移出预算归属（规划） | 以返回状态为准；接管显示控制者 |
| 查看 Worker 结果/交付物 | `WorkerGet/WorkerResult` + 复用文件/Diff API | 路径必须属于 Worker workspace | 只读预览；SHA-256/大小可见于详情 |
| 创建自动化 | `AutomationCreate` + `request_id` | 规则校验；schedule 必须显式 `grant_unattended` + `allow_external_side_effects`；不隐式授权 | 返回规则/schedule/下一次运行；grant 绑定 revision |
| 编辑/启停/删除规则 | `AutomationUpdate/SetEnabled/Delete` + `expected_version` | CAS；影响执行的改动使旧 grant 失效 | 显示“需要重新授权”，不自动续授权 |
| 授权 | `AutomationGrant` + `expected_version` | 仅 trusted-local 人类显式操作；绑定当前 revision | 更新 grant 状态/下一次运行 |
| 手动触发 | `AutomationTrigger` + `source=Manual` + `request_id` | 规则 enabled；request_id 幂等；预算/队列限制 | 返回同一 run（重放不重复创建）；运行历史新增 |
| 取消 run | `AutomationCancelRun` | queued/paused 直接取消；live 发 Runtime cancel 并等待终态 | 显示取消中→真实 Cancelled/Failed；不覆盖副作用 |
| 审批/澄清决定 | 现有 `ApprovalDecision` / `AnswerClarification` + session_id/request_id | 真实 session 与 offered decisions；人类身份；一次消费；失效请求不可批准 | 事件同步所有客户端；Needs You 同步移除/置已解决 |
| Needs You 列表 | 规划：`ManageBots` 聚合查询（服务端按 Bot/session 权威投影，复用 `BotView.pending`） | "pending" 必须对应 Runtime 实时 waiter；失效记录单列 | 跨 Bot 计数/过滤；打开后回到真实上下文 |
| 订阅/重连 | 复用 Runtime 事件流 + Bot Domain workspace channel；规划通用 bot event stream | 会话/对象作用域；幂等应用；重连重新快照 | 不重复订阅、不重复消费、不丢失已确认事件 |
| 修改 Grant/配置的模型请求 | 无对应模型工具 | Bot 工具面不含自动化/配置/授权命令 | 模型只能通过任务/Worker/查询工具工作 |

## 2. 幂等、并发与错误

- **稳定 request_id**：由客户端生成并在重试中复用；写操作以 Host 回执为准。结果未知时保持“结果未确认”，先刷新/对账，绝不自动换 ID 重发。
- **版本/CAS**：Bot config、SOUL、Task、Worker、Automation 更新都携带 observed version；`conflict` 响应显示“已被更新”，提供“载入最新”并保留用户草稿（不覆盖服务端）。
- **来源与作用域**：所有 Bot 管理要求 trusted-local `ManageBots`；Server/TCP/service token 不能变成 human/trusted-local。Desktop bridge 新增接口必须沿用同一验证，不得旁路 SQLite。
- **错误分类呈现**：
  - `invalid`：定位到字段，保留输入；
  - `conflict`：版本冲突，提供重新载入；
  - `blocked`：业务/安全阻塞（活跃 Worker、无证据、权限/预算），显示原因与合法下一步；
  - `not_found` / `wrong_workspace`：对象已删除/不在当前工作区，提供返回/切换；
  - `internal` / 传输失败：隐藏内部路径/堆栈，给重试或只读降级；不伪装成功。
- **幂等重放**：同 request_id 不同载荷返回 conflict；同载荷返回原对象；审批一次消费不可重放；取消请求不自动重试为成功。

## 3. 状态映射与“不推断”

| 来源事实 | UI 显示 | 禁止 |
| --- | --- | --- |
| `BotLifecycle` + runtime state + pending | 工作中/空闲/需要你/已暂停/不可访问 | 用本地定时器把“工作中”改“已完成” |
| `BotTaskState` | §Tasks 映射表 | 从 Worker terminal/模型文本推断 Done |
| `BotWorkerState` + runtime 真实 live | 准备中/执行中/等待你/完成/失败/中断/未知 | 把 Interrupted/Unknown 显示成功 |
| `BotAutomationRunState` | 等待/排队/运行/等待审批/等待澄清/完成/失败/取消/中断/未知/预算耗尽 | 进度到 100% 推断成功；`Completed` 推断 Task Done |
| `BotInteractionState` | 待处理/已失效/已批准/已拒绝/已回答/已取消/已跳过 | 已失效/终态仍显示可批准；跨 Session 答复 |
| 自动化 Grant revision | 有效/需要重新授权/不适用 | “启用”按钮隐式授予无人值守或外部副作用 |
| 模型 usage/预算 | 已观测请求/Token 与上限；缺失标注不完整 | 预知未来 token；缺失 usage 填 0 当准确 |

## 4. 确认与破坏性操作

必须有二次确认且显示具体对象/影响：

- 暂停并取消活动工作（勾选项明确列出开启自动化/活跃 Worker）。
- 删除 Bot（列出活跃 Worker/Run 阻塞；说明不删除 workspace/历史契约）。
- 取消 Task / Worker / Run。
- 任务人工验收（勾选“我已核验交付物并接受结果”）。
- 授予无人值守计划 / 外部副作用权限（逐项 checkbox + 规则 revision）。
- 修改权限为 Full（显式警告）；修改 MindSpace 为 `*`。
- 删除自动化规则、清理 Worker workspace（若已实现）——不自动 merge/push/删除工作成果。

## 5. 本地 UI 状态边界

允许本地保存：选中的 Bot、Tab、列表筛选、草稿文本框、主题/语言、最后访问页面。  
不允许本地保存为业务事实：Task Done、Approval 已批准、Run 完成、Grant 有效、未确认写操作结果、Bot 暂停/恢复状态、Needs You 有效项。重连/刷新后一律重新投影。

## 6. 通知规则

只对需要用户决策/终态异常发通知：需要审批、需要澄清、人工验收、任务失败、自动化失败、预算耗尽、运行中断。同一对象去重/合并；不在每次工具/状态更新时通知；通知无任何状态权威，点击只打开对应上下文。