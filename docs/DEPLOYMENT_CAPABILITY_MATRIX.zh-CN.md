# Server 模式部署能力矩阵（Linux 容器）

[English](DEPLOYMENT_CAPABILITY_MATRIX.md) · [容器部署](DEPLOYMENT.zh-CN.md)

状态定义：**PASS**（已在限定 Linux 容器环境实际验收）、**FAIL**（已实测且失败）、**BLOCKED_ENVIRONMENT**（宿主/平台缺必需能力）、**NOT_TESTED**（本轮未执行，不计 PASS）、**UNSUPPORTED**（设计上不提供）、**OPTIONAL**（按需显式启用/镜像变体，默认不启用）。

限定验收环境：R4 最终候选构建的 Ubuntu 24.04 运行时镜像（Linux x86_64），Debian 12 宿主（内核 6.1）、Docker Engine 20.10、Compose v2、宿主 AppArmor 启用；容器非 root（10001:10001）、`cap_drop ALL`、`no-new-privileges`、自定义 seccomp/AppArmor + `systempaths=unconfined`。R4 持久化验收将 Docker data-root、`/data`、`/workspace` 放在持久 ext4 存储上。可选工具链变体增加 `build-essential` + `python3`。其它内核/发行版/无 AppArmor 环境需自行验证，不得由 macOS PASS 推断。

| 能力 | 状态 | R4 本轮证据 / 边界 |
| --- | --- | --- |
| Runtime（Server 进程、SQLite 持久化、独占 home 锁、ready/drain 生命周期） | **PASS** | 容器启动/就绪；SIGTERM 优雅 drain 退出 0；SIGKILL/重建恢复；`/healthz` 与 `/readyz` 语义验证 |
| HTTP/SSE API（认证/作用域、幂等/冲突、SSE 快照/重连、命令 allowlist） | **PASS** | 真实 HTTP/SSE 驱动；幂等/冲突；跨实例 Token 401、Session/事件/附件 404；同 home 重复启动被拒绝 |
| Chat（多轮对话、流式输出、继续执行、重连快照） | **PASS** | 真实 Provider `turn_answered` 对话回合调用真实命令工具并写入工作区证明文件 |
| Goal（目标驱动、完成声明、真实工作） | **PASS** | 真实 Provider Goal 回合写入并验证文件，调用 `update_goal` 完成；Requirement artifact 检查使用工作区相对路径（绝对 `/workspace/...` 目标会被既有 Runtime 基线视为不可观测） |
| Plan（计划声明/确认） | **PASS** | `plan` 协作：`update_plan` 步骤持久化；`plan/confirm` 切换到 chat 并执行计划生成真实文件，确认前未写文件 |
| Context Compaction（上下文压缩） | **PASS** | 四轮会话经 `POST /context/compact` 压缩：`context_compacted from=8 to=4`，对话被持久摘要替换 |
| Memory（自动捕获与持久化） | **PASS** | 真实 Provider 回合捕获包含记忆事实的 observation 与 SQLite 账本到 `/data/memory`；容器 SIGKILL/重建后 observation 与账本保留；未评价观察质量 |
| Tools（read/write/edit/command） | **PASS** | 文件与 shell 工具在真实任务中执行；受限模式下 `.git`/`AGENTS.md`/`.leveler`/控制面路径受保护 |
| 内建编译/测试工具链 | **OPTIONAL** | 标准镜像精简、不内置且不自动下载；显式工具链变体（build-essential + python3）完成真实构建/测试与 MCP/Sub-Agent 验收 |
| MCP（stdio/Streamable HTTP 工具） | **PASS**（stdio） | stdio MCP 发现完成 `initialize`、`notifications/initialized`、`tools/list`；经 Server API 调用真实 `mcp__proof__record_proof` 并写入工作区证明；R4 未单独验收 Streamable HTTP |
| Skills（定义交付/信任/使用） | **PASS** | 发现用户技能；`load_skill` 触发定义信任并在 HTTP `allow_once` 后放行；技能正文引导写入并生成证明文件 |
| Sub-Agent / Delegation | **PASS** | 前台子 Agent 将精确结果返回并汇总到父 Agent 最终答复；后台子 Agent 运行中被记录，经 `POST /children/{id}/cancel` 取消、结算并停止其进程 |
| Permission / Approval（V2 Assisted、RequestApproval、审批 allow/deny、drain 中审批） | **PASS** | 验证 `assisted`→`request_approval`（V2）切换；FullAccess 创建/切换被部署策略 403 `policy_denied` 拒绝；读 Token 不能改权限；受限写围栏与审批 allow/deny 继续有效 |
| Linux 执行隔离（bwrap、用户/挂载/PID 命名空间、seccomp、控制面隐藏、子进程环境清理） | **PASS** | 安全探针 68/68（PID namespace 不暴露外部进程、secrets/sockets 隐藏、环境无 Provider 凭据、明文凭据拒绝）；R4 fail-closed 探针 7/7：正确配置可执行任务，默认 Docker 安全配置明确失败无降级，PATH 缺 bwrap 时沙箱策略拒绝 spawn 无降级 |
| Provider / Model（真实 Provider 请求、模型列表/配置、凭据隔离） | **PASS** | 真实 Provider 在容器内完成真实任务；`/v1/models` 列出配置模型；Provider key 仅存于容器环境变量/请求头；日志/事件/证据已脱敏 |
| 运行中模型切换 | **PASS** | 命令工具回合运行中 `PUT /model` 将 `configured_model` 切到第二个模型，执行中的回合保持原模型；下一回合使用新模型 |
| Execution Host（命令执行宿主、取消、子进程回收、tini PID 1） | **PASS** | 命令/后台任务经 Execution Host 执行；HTTP cancel 转 cancelled 且无副作用；PID 1 为 tini；Linux Execution Host 崩溃/恢复套件通过 |
| 后台任务（Background Task/PTY 后台） | **PASS** | 真实 Provider `background=true` 任务在回合结束后仍运行并最终 exit 0 写证明；探针验证 HTTP cancel；Linux PID namespace keeper 回归覆盖 launcher 正常/异常退出、取消、脱离进程组后代、自然结束与 PTY 后台任务；容器 HTTP 不暴露 PTY 终端 |
| Browser Use | **OPTIONAL** | 标准镜像不含浏览器；`/v1/capabilities` 如实报告 browser unavailable；未验收浏览器变体 |
| Computer Use | **UNSUPPORTED** | Linux 平台不支持模型工具（`/v1/capabilities` 报告 `supported:false, platform unsupported (linux)`）；不以桌面/外部 CLI 冒充 |
| Schedule（定时自动化） | **OPTIONAL** | `schedule.resident_dispatch=false`；Linux 无 OS 唤醒；外部系统通过 HTTP 触发普通任务受支持；进程内常驻派发留待独立任务 |
| Session Recovery & Persistence（SIGTERM/SIGKILL、容器重建、Docker daemon 重启、SQLite/WAL、文件事务） | **PASS** | 持久 ext4 Docker data-root + 独立持久 `/data`、`/workspace`；SIGKILL 与优雅重建；Docker daemon 停启后镜像/容器元数据保留；所有 SQLite `integrity_check` 为 ok 且 kill 后观测到 WAL；有效 prepared 文件事务在 resume 回合工具运行前恢复且无 unresolved 警告；未知外部副作用仅执行一次、不自动重放；宿主整机重启与物理磁盘故障 NOT_TESTED |
| 直连用户 Shell / 交互终端（`!command`/PTY） | **UNSUPPORTED**（HTTP 有意不暴露） | Server HTTP 保持 trusted-local 边界；本地 CLI/TUI/Desktop 行为不变；容器运维可用 `docker exec`（非 API 能力） |
| 自更新（Updater） | **UNSUPPORTED**（容器不启用） | 镜像不可变，升级由外部编排替换镜像；不自动更新 |
| Native Actions（邮件/日历等） | **UNSUPPORTED**（Linux 无平台 provider） | 平台能力限制；不作为 Server 容器能力 |
| 明文凭据配置 | **PASS（拒绝）** | Server 启动拒绝 Provider/`[web.search]` 明文 `api_key` 且不回显；要求 `api_key_env` + 运行时环境注入；本地 CLI/TUI 兼容不变 |
| 多实例扩缩容/隔离/独立恢复 | **PASS** | A/B/C 并行真实任务、D 无中断扩容、B 优雅缩容、A 持久卷重建恢复、跨实例 Token/Session/事件/附件负向验证；共享可写 Workspace 为部署违规且不提供分布式锁 |

> 说明：本矩阵只陈述 R4 Linux 容器实际验收范围；未执行项保持 NOT_TESTED/OPTIONAL/UNSUPPORTED，未用 macOS 或本地进程结果代替。详细证据与原始日志位于内部 R4 验收记录（不进入公开源码树）。
