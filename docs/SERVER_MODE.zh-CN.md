# Server Mode 契约（v1）

状态：R3 在 R2 实现基础上完成标准容器镜像、Linux 执行/安全实测与多实例真实验收（详见 `docs/dev/server-mode-r3/` 内部报告，未进入 Git）；容器与安全部署见[容器部署](DEPLOYMENT.zh-CN.md)与[部署能力矩阵](DEPLOYMENT_CAPABILITY_MATRIX.zh-CN.md)。本契约描述 `leveler server` 的对外 HTTP API v1、认证授权、生命周期、实例隔离与边界；不引入第二套 Runtime/状态机。

## 1. 架构位置与复用

- **产品 Host 层**：`products/codeleveler/leveler-server` 位于现有 `Application`、`InProcessRuntimeClient`、`leveler-runtime-host::prepare_daemon`、本地 Unix socket 所有权与 `leveler-client-protocol` DTO 之上。
- **入口**：现有 `leveler` 主二进制新增 `leveler server` 子命令（`leveler serve` 本地 Runtime Host 行为保持不变）。Execution Host 仍由 `<current_exe> execution-host` 自派生。
- **复用而非复制**：会话创建、命令收据/幂等/版本 CAS、Turn/Task/Goal/Plan、审批与澄清、工具/权限执行、Provider、SQLite 持久化、启动恢复与 Execution Host 全部由既有运行时完成；`leveler-server` 只做 HTTP/SSE 适配、认证/授权、部署策略、home 独占锁与 drain-first 生命周期。
- **禁止事项**：不新增集群控制面、Worker Registry、Gateway、分布式调度器、Redis、Kafka、PostgreSQL；不复制 Agent Loop 或 Session 状态机；不把现有 loopback framed IPC 暴露为公共接口；不通过任意 `ClientCommand` 透传绕过策略。
- **产品层小改动**：`leveler-coding-core::LevelerHome::server_lock()`（home 锁路径）、`leveler-app::Application::assemble_for_home`（用显式 home 的 `config.toml` 作为全局配置源）、`Application::startup_recovery_status()`（`/readyz` 读取结构化恢复状态）。

## 2. 启动配置

| CLI / 环境变量 | 说明 |
| --- | --- |
| `--repo <DIR>` / 全局 `--repo` | 绑定的唯一可写 workspace；默认当前目录；必须是存在的目录；拒绝 `--no-workspace` |
| `LEVELER_HOME` / 全局 `--home` | **必须显式、绝对、非空**；拒绝临时目录回退；不存在时创建 0700；不得与 workspace 互相包含 |
| `--config-dir` / `LEVELER_CONFIG_DIR` | 配置目录，沿用 `Layout` 解析 |
| `--listen <ADDR>` / `LEVELER_SERVER_LISTEN` | 默认 `127.0.0.1:8787`；端口 0 非法；绑定失败快速退出（不重试/不换端口） |
| `--token-file <PATH>` / `LEVELER_SERVER_TOKEN_FILE` | 必填；文件必须位于 `<LEVELER_HOME>/secrets/` 下 |
| `--model <provider/model>` | 默认模型；解析顺序沿用 CLI（显式 → 项目默认 → 全局默认 → 首个已配置模型）；显式/默认模型缺 Provider 凭据启动失败；无模型仍可启动（agent turn 报错） |
| `--permission request-approval\|assisted\|full-access` | 默认权限；未给时沿用项目默认；`full-access` 需 `--allow-full-access`，否则启动失败 |
| `--allow-full-access` | 默认 false；为 true 才允许请求/切换 FullAccess |
| `--auto-approve` | 默认 false；部署者显式进程级审批旁路（高危，能力接口如实报告） |
| `--deny-network` | 透传运行时命令与网络工具限制 |
| `--shutdown-grace-secs <N>` / `LEVELER_SERVER_SHUTDOWN_GRACE_SECS` | 默认 25；`0` 立即强制退出 |
| `--ready-file <PATH>` | 可选；启动绑定完成后原子写入 0600 JSON：`{pid, listen, runtime_id, version, build, started_at}`；**不含 token** |

### 2.1 Token 文件

```json
{
  "tokens": [
    {"name": "muxlayer", "scopes": ["read", "write"], "token": "<>=32 可见 ASCII 字符>"}
  ]
}
```

校验（任一失败启动失败，错误不包含 token 值）：
- 文件是常规文件而非符号链接，位于 canonical `<LEVELER_HOME>/secrets/` 的直接子文件，`secrets/` 本身不是符号链接；
- Unix 权限必须为 `0600`，属主为当前有效 UID；文件 ≤ 1 MiB；
- JSON 合法、未知字段拒绝；1..=256 个 token；`tokens` 非空；
- `name` 非空、去除首尾空白非空、≤128 字节、无控制字符且唯一；
- `token` 32..=4096 字节可见 ASCII（0x21..=0x7e）且唯一；
- `scopes` 非空，取值仅 `read`、`write`、`admin`；
- 可选的 `bot_workspace` 是已有目录的绝对路径。启动时解析为规范路径，示例为 `"bot_workspace": "/srv/project"`。只有与实例绑定工作区完全相同时才开放该工作区的 Bot 查询和订阅。旧令牌保持原权限。
- 认证使用 SHA-256 摘要比较，不短路遍历全部 token；令牌永不写入日志、响应或 ready 文件；
- 轮换 = 替换文件并重启；SIGHUP 仅记录日志并忽略。

## 3. 认证与作用域

- `GET /healthz`、`GET /readyz` 无需认证；其余所有路径（含未知 `/v1/...` 路径）都要求 `Authorization: Bearer <token>`，否则统一 `401 {"error":{"code":"unauthorized"}}`，不区分原因。
- 禁止把 token 放 URL/query/cookie。
- 作用域层级 `read < write < admin`：`write` 隐含 `read`，`admin` 隐含两者。
- 权限不足 -> `403 forbidden`；部署策略拒绝 -> `403 policy_denied`。

| 作用域 | 允许 |
| --- | --- |
| `read` | 会话 GET、会话 SSE、读取附件、模型/工作区/能力/信息。Bot 查询和订阅还需匹配的 `bot_workspace` |
| `write` | `read` + 会话创建、消息/Goal/Resume、steer/取消/中断/任务取消、审批与澄清（`approve_once`/`approve_session`/`deny`）、定义信任（`allow_once`/`deny`）、模型/思考/权限（策略内）/协作轴、计划确认、Compaction、恢复确认、重命名/归档/分叉/删除、检查点恢复、取消子 Agent/工具调用/后台任务、附件上传 |
| `admin` | `write` + 持久化审批决定（`approve_always`/`approve_project`）+ 持久化定义信任（`trust_current_version`）+ 后续 admin 管理面（当前未开放） |

## 4. 部署策略与命令 allowlist

- 集中式 allowlist 位于 `leveler-server/src/policy.rs`，所有经 HTTP 投递的命令在适配层再次校验；未列出的命令默认拒绝。
- 不暴露：`RunUserShell`、`RunInteractiveShell`、`UserShellInput`、`BackgroundUserShell`、`CancelUserShell`、终端、`Quit`、`ShutdownWhenIdle`、`ForceRetire`、`TryRetireIfIdle`、`SetDefaultModel`、`QueryDiagnostics`、`QuerySettings`、`QueryToolOutput`、`QueryGlobalTasks`、`ManageMcp`、`ManageSchedule`、`AddAttachment {path}`、`AddClipboardImage`、无 session 的 `FetchAttachment`、`SubmitUserInput` 的明文凭据捕获/`plaintext_secret_ack`、`CaptureSecret`、`RevokeSecret`、`ClearConversation`、`CreateWorkspaceSelection::Managed/None`。
- 不提供通用 `/v1/commands` 或任意 `ClientCommand` 透传端点。
- 权限模式：请求或切换 `full_access` 仅在 `--allow-full-access` 时允许，否则 `403 policy_denied`；若同 home 中已存在 `full_access` 会话（历史或本地客户端创建），未开启部署开关时 HTTP 命令同样 `403 policy_denied`，不得成为远程 FullAccess 通道；会话创建不接受客户端 `approval_policy` 字段（严格 DTO 拒绝未知字段）；部署 `--auto-approve` 时适配层固定 `AutoApprove`，否则固定 `Interactive`。
- 审批决定：HTTP 服务 Token 不是真人交互面。每个决定投递前都会核对快照中的 pending 审批：人工专用同意（`requires_human_consent`，例如技能定义写入与无人值守定时授权）对任何决定都返回 `403 policy_denied`；`approve_project` 仅在 `project_available()==true` 时允许；`approve_always` 仅在 `always_persists==true` 时允许；`approve_always`/`approve_project` 还需 `admin`。新命令 id 在无 pending 审批时由投递返回 `422 runtime_rejected`；相同命令 id 的已完成重试保持幂等。审批一次性、session/请求绑定、重放/跨 session/重启拒绝仍由运行时权威校验。
- 无任何订阅者时审批自动拒绝由既有运行时执行；需要处理审批的客户端必须保持该 session 的 SSE 连接。
- 附件只接受 multipart 字节上传，URL 中只有 session 归属校验后的内容寻址下载；没有按宿主路径导入或任意文件读取接口。

## 5. HTTP 通用约定

- 所有业务接口前缀 `/v1`；`/healthz`、`/readyz` 无前缀。响应头 `X-CodeLeveler-Api-Version: 1`（`/v1` 路径）与 `X-Request-Id: srv-<hex>`。
- JSON 响应 `application/json; charset=utf-8`；SSE `text/event-stream`；附件下载返回原始字节、`Content-Type`、`Content-Length`、`ETag: "<sha256>"`、`Cache-Control: private, no-store`、`X-Content-Type-Options: nosniff`。
- 请求 DTO 严格解析：未知字段、未知枚举值、缺失必填字段、非法 JSON 均 `400 invalid_request`；JSON `Content-Type` 必须为 `application/json`（否则 `415 unsupported_media_type`）；multipart 必须为 `multipart/form-data`。
- 所有状态变更请求（POST/PUT/DELETE）必须携带唯一 `Idempotency-Key` 头：1..=128 字符，字符集 `[A-Za-z0-9._:-]`；缺失/重复/非法 -> `400 invalid_request`。
  - `POST /v1/sessions` 映射为 `CreateSessionRequest.request_id = CommandId(key)`；
  - 其他命令映射为 `CommandEnvelope { command_id, session_id, expected_version, issued_at, command }`，经 `deliver_protocol` 投递；
  - 幂等语义来自运行时收据：同 key + 同 session + 同 payload 已完成 -> 成功返回（不重复执行）；同 key 不同 payload/session -> `422 runtime_rejected`；未结算崩溃窗口 -> `409 outcome_unresolvable`，绝不自动重放；
  - 缺少 `expected_version` 的版本化命令 -> `428 precondition_required`，不消费 key。
  - 在**准入之前**就被明确拒绝的请求（例如会话已有进行中回合时的 `POST /messages`，或携带模型不可读图片的消息）是确定性答复：返回明确 4xx 错误并把 key 释放为可重试（收据 `failed`），条件解除后同 key 同 payload 重试会重新评估；不会先回 `202` 再丢弃，也不会留下"已被准入、结果未知"的 `outcome_unresolvable` 收据。已经开始派发后的失败仍按保守语义记为 `outcome_unknown` / `outcome_unresolvable`，因为无法排除部分副作用。
- 版本化命令（`PUT model|thinking|permission|collaboration`、`POST rename`）必须带 `expected_version`（最近快照 `last_sequence`，null 按 0）；陈旧版本由运行时 CAS 拒绝并映射为 `422 runtime_rejected`（message 说明 resync required）；重试同 key 同 payload 即使版本已前进仍幂等成功。
- 限制：JSON 请求体 ≤ 1 MiB；`content`/`goal`/`objective`/`answer`/计划正文 ≤ 100,000 字符；附件原始字节 ≤ 20 MiB（`leveler_media::MAX_IMAGE_BYTES`），multipart 封装 ≤ 24 MiB；单消息/回答附件 ≤ 16 个；附件名称 1..=1024 字节 UTF-8 无控制字符；普通请求超时 30s；查询命令等待匹配事件 ≤ 30s（`GET /v1/sessions`）。
- 202/200 只表示命令被运行时接收/提交，**不等于执行完成**；终态必须从 SSE 事件或快照读取。
- `GET /healthz` -> `200 {"status":"ok"}`。
- `GET /readyz`：`200 {"status":"ready","checks":{listening,ownership,recovery,draining},"model":{configured},"warnings":[]}` 或 `503 {"status":"not_ready","checks":{...},"reasons":[...],"retryable":true}`；`reasons` 仅来自白名单：`starting`、`ownership_unavailable`、`startup_recovery_running`、`startup_recovery_failed`、`draining`。响应不含路径/token/内部错误。`model.configured` 不决定就绪。

### 5.1 错误契约

```json
{
  "error": {"code": "session_not_found", "message": "...", "retryable": false, "details": {}},
  "request_id": "srv-..."
}
```

| HTTP | `code` | 触发 |
| --- | --- | --- |
| 400 | `invalid_request` | 参数/JSON/字段/限制/路径 ID/幂等键非法 |
| 401 | `unauthorized` | 缺失/错误/未知 token（统一响应） |
| 403 | `forbidden` | token 缺 scope |
| 403 | `policy_denied` | FullAccess/AutoApprove/持久审批/持久信任/管理面策略拒绝，或审批请求不满足可用性 |
| 404 | `session_not_found` / `attachment_not_found` / `not_found` | 未知会话 / 附件无权限或不存在（统一） / 未知路由或隐藏能力 |
| 405 | `method_not_allowed` | 不支持的方法 |
| 409 | `steer_conflict` / `ownership_conflict` / `recovery_required` / `outcome_unresolvable` | 运行时类型化错误 |
| 413 | `payload_too_large` | 请求体/字段/附件超限 |
| 415 | `unsupported_media_type` | Content-Type 不支持 |
| 422 | `workspace_mismatch` | 创建会话请求的 workspace 不等于实例绑定根 |
| 422 | `runtime_rejected` | 运行时/clients 的类型化 Runtime 拒绝（模型未配置、版本/幂等冲突、待审批不存在、无 live waiter 等）；message 经路径脱敏与长度限制 |
| 428 | `precondition_required` | 版本化命令缺 `expected_version` |
| 429 | `at_capacity` | SSE 连接数达到上限（64） |
| 500 | `internal_error` | 适配层/运行时未预期错误；不返回堆栈、SQL、内部路径或原始错误文本，仅 `request_id` |
| 503 | `draining` / `outcome_unknown` | 排空期间拒绝新工作 / 运行时未知结果 |
| 504 | `query_timeout` | 查询等待超时或请求处理超时 |

错误 message 对已知 home/workspace/config/state 绝对路径做占位替换；包含 SQL/SQLite/panic 噪音的运行时文本替换为通用提示。路径、请求体、Authorization 与 token 不写入日志。

## 6. 端点

### 6.1 发现

| 方法/路径 | 作用域 | 语义 |
| --- | --- | --- |
| `GET /healthz` | 公开 | 进程事件循环存活 |
| `GET /readyz` | 公开 | 就绪与排空状态 |
| `GET /v1/info` | read | `api_version`、`server {listen,started_at,draining}`、`runtime`（`RuntimeInfo`）、`limits`；不含 token/home/state 路径 |
| `GET /v1/capabilities` | read | 从宿主真实观测导出的能力/策略：features、protocol；`full_access_allowed`/`auto_approve` 如实反映部署开关；`features.browser` 复用与回合工具组合相同的共享 Browser 能力事实（保持 `available`/`product`/`reason` 向后兼容，并新增 `installed`、`supported_candidate`、`default_available`、`default_candidate`、`default_reason`、`tool_available`、`candidates`、`live`、`live_connected`、`live_product`、`live_candidate`、`live_capabilities`）；`available` 等于 `tool_available`（存在受支持候选或已有 live 会话），默认选择失败单独在 `default_available`/`default_reason` 报告；原因经脱敏；computer_use 来自平台支持常量；schedule 报告真实 backend 与 `resident_dispatch=false` |
| `GET /v1/models` | read | 已配置模型列表 `{models:[{id,provider,model_id,context_window,vision}], default}`；不返回 key/headers/路径 |
| `GET /v1/workspace` | read | `{root,exists,is_repo,branch,config_fingerprint}`；只读，不切换 workspace |

### 6.2 会话与事件

| 方法/路径 | 作用域 | 映射与结果 |
| --- | --- | --- |
| `POST /v1/sessions` | write | 创建会话（identified）；请求 `{goal, model?, mode?, collaboration?, permission_contract?, workspace?}`；严格禁止 `approval_policy`；`workspace` 仅省略/`"default"`/`{"path": "<绑定 canonical 路径>"}`，否则 `422 workspace_mismatch`；`201 SessionBootstrap`；同 key 同 payload 重试返回同一会话 |
| `GET /v1/sessions` | read | `RequestSessionList`；`{sessions: UiSessionSummary[]}`（含归档，与 `list_sessions(true)` 一致）；等待超时 `504 query_timeout` |
| `GET /v1/sessions/{id}` | read | `snapshot(id)` 返回 `UiSessionSnapshot`（去除 `preview_path`/`source_path`）；未知 `404 session_not_found` |
| `GET /v1/sessions/{id}/events` | read | SSE，见第 7 节；未知会话在流前返回 `404 session_not_found` |
| `POST /v1/sessions/{id}/messages` | write | `SubmitMessage {content, attachments?}`；仅在持久准入后 `202` ack。会话已有进行中回合时返回 `422 runtime_rejected`（"already has an active turn"）：可用 `/turns/steer` 追加到运行中回合，或等待后重试；不会存储、也不会静默丢弃 |
| `POST /v1/sessions/{id}/goals` | write | `RunGoal {objective, attachments?, require_new_turn?}`；`202` |
| `POST /v1/sessions/{id}/resume` | write | `ResumeTask {content}`；`202` |
| `POST /v1/sessions/{id}/turns/steer` | write | `SteerCurrentTurn {content, attachments?, message_id?}`；`202` |
| `POST /v1/sessions/{id}/turns/cancel` | write | `CancelCurrentTurn`；`202`（无 body） |
| `POST /v1/sessions/{id}/turns/interrupt` | write | `InterruptCurrentTurn {start_next?=true}`（可空 body）；`202` |
| `POST /v1/sessions/{id}/tasks/cancel` | write | `CancelTask`；`202`（无 body；已知崩溃耐久性限制沿用运行时契约，ACK 不等于已终止） |
| `POST /v1/sessions/{id}/approvals/{approval_id}/decision` | write（持久决定需 admin） | `ApprovalDecision {decision}`；`202` |
| `POST /v1/sessions/{id}/clarifications/{clarification_id}/answer` | write | `AnswerClarification {answer, attachments?}`；空 answer 且无附件为显式跳过；`202` |
| `POST /v1/sessions/{id}/definition-trust/{request_id}/decision` | write（`trust_current_version` 需 admin） | `DefinitionTrustDecision {decision}`；`202` |
| `PUT /v1/sessions/{id}/model` | write | `SelectModel {model, expected_version}`；模型未配置 `422 runtime_rejected`；`200` ack |
| `PUT /v1/sessions/{id}/thinking` | write | `SetThinkingLevel {level: "auto|off|minimal|low|medium|high|max"\|null, expected_version}`；缺失/未知 level 或未知字段 `400`；`200` ack |
| `PUT /v1/sessions/{id}/permission` | write | `SetPermissionProfile {mode, contract?="v1"\|"v2", expected_version}`；FullAccess 受策略；`200` ack |
| `PUT /v1/sessions/{id}/collaboration` | write | `SetProductAxes {collaboration: chat|plan|goal, expected_version}`，适配层填 `work_profile="single"`；`200` ack |
| `POST /v1/sessions/{id}/plan/confirm` | write | `ConfirmPlan {content}`；`202` |
| `POST /v1/sessions/{id}/recovery/acknowledge` | write | `AcknowledgeCrashWindow`；`202` |
| `POST /v1/sessions/{id}/attachments` | write | multipart `name` + `file`；`201 AttachmentRef`（去除本地路径）或超时/lag/closed 时 `202` command ack（绝不伪造成功）；同 key 重试返回缓存 `201` |
| `GET /v1/sessions/{id}/attachments/{sha256}` | read | `fetch_session_attachment`；需 64 位小写 hex（否则 `400`）；无权/不存在统一 `404 attachment_not_found` |

### 6.3 已实现的可选控制端点

| 方法/路径 | 作用域 | 命令 |
| --- | --- | --- |
| `POST /v1/sessions/{id}/context/compact` | write | `CompactContext` |
| `POST /v1/sessions/{id}/rename` | write | `RenameSession {name, expected_version}`（`200` ack） |
| `POST /v1/sessions/{id}/archive` / `unarchive` / `fork` | write | 对应命令 |
| `DELETE /v1/sessions/{id}` | write | `DeleteSession` |
| `POST /v1/sessions/{id}/checkpoints/{checkpoint_id}/restore` | write | `RestoreCheckpoint` |
| `POST /v1/sessions/{id}/children/{child_id}/cancel` | write | `CancelChild` |
| `POST /v1/sessions/{id}/tool-calls/{call_id}/cancel` | write | `CancelToolCall` |
| `POST /v1/sessions/{id}/background/{task_id}/cancel` | write | `CancelBackgroundTask` |

### 6.4 未暴露能力

历史/上下文/用量/预算/可观测性查询、`ManageSteer` 队列编辑接口、Review 系列、Agent/Skill/Memory 发现与管理、调度/MCP/设置/诊断管理面、直连 shell/终端、进程生命周期控制、全局任务/原始工具输出、任意 ClientCommand 透传均未在 HTTP 暴露。需要时按兼容规则在后续版本新增。

### 6.5 Bot 只读查询与订阅

在令牌文件中为已有 `read` 或更高权限的令牌单独配置 `bot_workspace`。通过 `GET /v1/capabilities` 的 `features.bot_read` 和 `features.bot_events_sse` 检查本令牌的访问权。缺少授权或工作区不匹配时返回 `403`，越界资源和不存在的资源统一返回 `404`。请求头、客户端自报来源或查询参数无法授予权限。

| GET 路径 | 返回内容 |
| --- | --- |
| `/v1/bots`、`/v1/bots/{bot_id}` | 列表 `{bots,has_more}` 或单项 `{bot}`，含生命周期、配置和 SOUL 版本 |
| `/v1/bots/{bot_id}/{collection}`、`/v1/bots/{bot_id}/{collection}/{id}` | `collection` 取 `tasks`、`workers`、`automations`、`runs`。列表用复数键并返回 `has_more`，单项用单数键，例如 `{task}` |
| `/v1/bots/{bot_id}/events` | SSE，每次连接先发送 `snapshot`，含 `bot`、四个子列表的第一页和各自的 `has_more`。变化时发送新的完整快照 |

使用持久 ID 查询。列表按更新时间和 ID 降序排列，每页最多 100 条，可传 `?offset=100`。显式指定其他工作区的任务和外部目录 Worker 不可见。响应只含状态摘要和经过脱敏的名称或标题，省略 SOUL 正文、提示词、路径、执行结果、审批内容和会话 ID。订阅与会话 SSE 共用连接上限。通知积压或每 15 秒复核时重新读取授权范围，内容未变时不发送新数据。资源移出授权范围或读取失败时断开，重连重新获取快照。

HTTP 不提供 Bot 创建、修改、触发、授权和人工审批。管理操作使用本地 `leveler bot --help` 所列入口或受信任的本地客户端。只读查询无写入凭证和 CAS 副作用，原会话写入仍遵循第 5 节。

在默认监听地址查询并订阅。将已授权的令牌放入当前 Shell 变量 `TOKEN`，从查询结果取出一个 `BOT_ID`。

```sh
printf 'Authorization: Bearer %s\n' "$TOKEN" | curl -fsS -H @- http://127.0.0.1:8787/v1/bots
printf 'Authorization: Bearer %s\n' "$TOKEN" | curl -fsSN -H @- "http://127.0.0.1:8787/v1/bots/$BOT_ID/events"
```

## 7. SSE 契约

- 连接：`GET /v1/sessions/{id}/events`，`Authorization: Bearer <token>`；流前错误以 JSON 返回（401/403/404）。
- 建立顺序：先 `subscribe_session(id)` 持有 broadcast receiver，再 `snapshot(id)`；成功返回 200 `text/event-stream; charset=utf-8`，`Cache-Control: no-cache`、`Connection: keep-alive`、`X-Accel-Buffering: no`。
- 首帧 `event: snapshot`，`id: 1`，`data` 为 `UiSessionSnapshot` JSON（去除 `preview_path`/`source_path`）；`last_sequence` 是持久锚点。
- 后续帧 `event: runtime_event`，`data` 为 `RuntimeEvent` 原生 JSON（`type` tag，去除本地路径字段）；`id` 为连接内单调递增序号（非跨连接游标）。
- 每 15s 发送 `: keepalive` 注释；SSE 无总超时。
- 慢消费者 `Lagged`：发送 `event: resync_required`（`{"reason":"lagged","skipped":N,"last_sequence":...}`）并关闭连接；`Closed` 关闭连接。不静默丢事件、不阻塞运行时。
- 连接上限 64（超限 `429 at_capacity`）；断线/关闭连接只丢弃该 receiver，不取消 turn、不停止后台任务；重连得到新快照（快照权威），不使用 `Last-Event-ID` 重放瞬态事件。
- 无订阅者时审批在运行时 liveness tick 后自动拒绝；澄清保持挂起、可凭 session 作答并在重启后按 owed continuation 继续。
- 排空期间允许新建 SSE 连接（事件重连）与继续读取；最终关闭阶段服务端结束所有 SSE 流。

## 8. 生命周期

1. 解析/校验配置（显式 home、workspace 归属、token 文件、监听地址、策略开关）。
2. 取得 home 独占锁（`<home>/run/server.lock`，flock；失败即退出并说明已有实例）。
3. `Application::assemble_for_home`（全局配置来自显式 home 的 `config.toml`）；解析可选默认模型并做 Provider key 预检；解析默认模式/权限契约并受部署策略约束（项目默认 FullAccess 在未允许时降为 Assisted 并告警）。
4. 构造 `InProcessRuntimeClient`（接入进程 shutdown 令牌与 `LocalWaiters`；`auto_approve` 仅部署开关为真时生效）；启动配置 watcher、capability refresh、config bridge。
5. `prepare_daemon`：绑定 per-workspace Unix socket（单 daemon 独占锁），获取 runtime_id，打开 DB/engine，`reap_after_restart(EndedBoots)` + `finish_reaped_sessions`（冲突只记日志不重放），媒体清扫，异步 `spawn_startup_recovery(true)`。
6. 绑定 HTTP listener（失败快速退出并释放锁）；设置 `listening=true`；写 ready 文件（0600、原子 rename、无 token）；启动 HTTP 与 Unix socket 服务与既有维护任务（工具产物清扫、记忆捕获恢复）。
7. 不启动空闲回收；生命周期只由信号/进程错误决定。SIGHUP 记录并忽略。

**排空（SIGTERM/SIGINT）**：
1. 置 `draining=true`；`/readyz` 立即 503（`reasons:["draining"]`）。
2. 投递 `ShutdownWhenIdle { reason: RestartRequested }`；运行时停止新准入并在主 turn 与运行时后台阻挡归零后取消进程 shutdown 令牌。
3. 排空期间 HTTP 准入：所有 GET/SSE 重连、审批决定、澄清回答、定义信任决定、取消/中断、任务取消、恢复确认继续允许；创建 Session、消息/Goal/Resume、Steer、计划确认、设置 PUT、附件上传返回 `503 draining`。HTTP 策略绝不阻断正在排空任务的必要交互。
4. 宽限内排空成功：取消服务端 shutdown 令牌（关闭 SSE、停止接受、等待在途请求，5s 超时），`finish_daemon_retirement()` 结算 `OwnBoot`（不取消/不杀），请求 Execution Host 空闲回收（≤5s），退出码 0。
5. 宽限到期或排空启动失败：记录告警，发送 `Quit`（`finish_shutdown(true)`：取消自有活跃 turn、结算终态、停止运行时后台任务），关闭监听，请求 Execution Host 回收，退出码 1。下一次启动由既有 `reap_after_restart`/startup recovery 处理未结算状态；未知外部副作用不重放，crash window 需显式 `POST /recovery/acknowledge`。

## 9. 实例隔离与部署约束

- 一实例 = 一个 `LEVELER_HOME` + 一个可写 workspace 根 + 一个监听地址 + 一组 token。
- 新 home 锁拒绝同 home 的第二个 Server（即使 workspace 不同）；每 workspace Unix socket 锁继续防止同一 runtime 源被两个 daemon 占用。
- **已知边界**：现有文件写 advisory 锁位于各自 home 的 `run/locks`，不跨 home 协调；两个不同 home 挂载同一可写 workspace 时 home 锁无法防止并发写。外部编排系统必须保证每个可写 workspace 只挂给一个实例；共享 workspace 的另一个实例不受保护，不得标记为隔离通过。
- 多实例独立运行通过部署更多进程/容器实现；不实现跨实例 session 迁移、服务发现、分布式锁或网关。
- 非 Full Agent 沙箱遮蔽 `<home>/secrets/`、`<home>/run/sockets/` 等控制面路径；token 必须放 secrets 目录；Provider 凭据通过环境变量 + `api_key_env` 注入。Server 启动时拒绝 `config.toml` 中非空的明文 Provider 或 `[web.search]` `api_key` 且不回显密钥；本地 CLI/TUI 配置行为不变。容器部署见[容器部署](DEPLOYMENT.zh-CN.md)。
- **浏览器隔离（单租户）**：Server 上每个 Agent 会话首次使用时按需获得独立的临时 Browser 实例和该 Server home 下的临时 Profile，默认不共享页面、Tab 或 Cookie。同一单租户 home 中配置的持久环境通过真实 OS Profile 锁保证独占。HTTP API 不提供 Profile 路径管理，客户端传入路径不能取得本地数据；浏览器工具只接受 Host 颁发的环境 id。不同租户必须使用独立 Server 进程和独立 `LEVELER_HOME`。Server 排空/停止时关闭自有实例；被中断网页动作的未知副作用不会自动重放。
- 生产 HTTP 明文仅在私网或 TLS 终止入口网关之后使用；SSE 代理需关闭响应缓冲。

## 10. 定时任务承载（R3 结论：不在容器内常驻派发）

- 现有 `leveler-schedule::Dispatcher` 可进程内构造：`ScheduleStore::open`、`Dispatcher::new(store, Arc<dyn RuntimeConnector>)`，并接收 `NativeActionExecutor`、`UsageReader`、`NotificationGateway` traits；`RuntimeConnector` 返回 `Arc<dyn LocalRuntimeService>`。Server Host 已持有的 `InProcessRuntimeClient` 实现了该 trait，且 Server 仍绑定并服务本地 Unix socket，因此现有本地 `schedule serve` / dispatcher 可以作为普通本地客户端连接 Server。
- **尚未支持安全进程内复用的证据**：
  1. 生产适配器 `NativeExecutor`、`SessionUsage`、`DaemonConnector` 位于 `leveler-cli/src/schedule_cmd.rs`（私有），不在共享产品 crate；Direct 复用需将其下沉到共享层。
  2. 调度 Agent 运行会按 unattended grant 创建 `AutoApprove` 会话；与 Server 默认禁止进程级 AutoApprove 的策略冲突，需先定义明确授权模型，不能借进程内连接绕过部署策略。
  3. 调度定义可指定任意 workspace，而 Server 绑定单 workspace；进程内连接必须拒绝/阻塞非绑定 workspace 的调度，或明确报错。
  4. 生命周期需与 drain 耦合：排空开始后停止 claim 新到期项；Linux 无 OS wakeup 后端（`wakeup::backend_name()=="unsupported"`），必须由常驻循环覆盖。
- R3 继续复用现有 Dispatcher，但不在 Server 容器内启动常驻派发循环：`/v1/capabilities` 报告 `schedule: {backend, resident_dispatch: false}`。安全复用仍需共享适配器、绑定 workspace 且尊重 drain 的 connector、unattended AutoApprove 授权模型，且 Linux 无 OS 唤醒后端。外部业务系统通过 HTTP API 触发普通任务；进程内派发留待独立任务评审。详见[部署能力矩阵](DEPLOYMENT_CAPABILITY_MATRIX.zh-CN.md)。

## 11. 兼容策略

1. `/v1` 为主版本；同主版本只做向后兼容新增（端点、可选字段、事件、错误码）；删除/改名/类型改变/语义收紧需 `/v2`。
2. 请求 DTO 严格拒绝未知字段，防止被忽略却改变语义的参数；响应新增字段客户端必须忽略未知字段。
3. `RuntimeEvent` 是开放联合：客户端必须容忍未知事件类型并以快照为权威。
4. 审批决定/信任决定枚举只增不改；请求未知值 `400`；响应未知枚举保守处理。
5. 弃用端点先文档标记并带 `Deprecation`/`Sunset` 头，至少保留一个 minor 周期。
6. `GET /v1/info` 暴露实际运行时 `protocol`（当前 1.24）；HTTP v1 不绑定底层 minor。

## 12. 已知限制与残余风险

- `ClientError` 未新增结构化版本/幂等冲突枚举；这类拒绝映射为 `422 runtime_rejected` + message（未做脆弱文本匹配制造伪精确错误码）。
- 未实现内置 TLS 与 Token 热重载（需重启）；未实现认证失败限流（依赖 token 强度与入口网关）；SSE 上限固定 64。
- 附件 MIME 由运行时媒体库按内容检测并保留既有扩展名回退；消息与回答只接受会话拥有的 image 附件，跨 session 下载统一 404。
- Server 已在启动阶段拒绝 Provider 或 `[web.search]` 的明文凭据；部署通过环境变量与 `api_key_env` 注入，本地 CLI/TUI 行为不变。
- 定时任务进程内派发保持关闭（`resident_dispatch=false`）；容器化与多实例行为见[容器部署](DEPLOYMENT.zh-CN.md)和[部署能力矩阵](DEPLOYMENT_CAPABILITY_MATRIX.zh-CN.md)；限定 Linux 容器环境之外仍需自行验证。
