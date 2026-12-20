# Server 模式部署能力矩阵（Linux 容器）

[English](DEPLOYMENT_CAPABILITY_MATRIX.md) · [容器部署](DEPLOYMENT.zh-CN.md)

状态定义：**PASS**（已在限定 Linux 容器环境实际验收）、**FAIL**（已实测且失败）、**BLOCKED_ENVIRONMENT**（宿主/平台缺必需能力）、**NOT_TESTED**（本轮未执行，不计 PASS）、**UNSUPPORTED**（设计上不提供）、**OPTIONAL**（按需显式启用/镜像变体，默认不启用）。

限定验收环境：Ubuntu 24.04 运行时镜像（Linux x86_64），Debian 12 宿主（内核 6.1）、Docker Engine 20.10、Compose v2、宿主 AppArmor 启用，容器使用自定义最小 seccomp/AppArmor + `systempaths=unconfined`，非 root（10001:10001）、`cap_drop ALL`、`no-new-privileges`。可选工具链变体为 `build-essential` + `python3`。其它内核/发行版/无 AppArmor 环境需自行验证，不得由 macOS PASS 推断。

| 能力 | 状态 | 本轮证据 / 边界 |
| --- | --- | --- |
| Runtime（Server 进程、SQLite 持久化、独占 home 锁、ready/drain 生命周期） | **PASS** | 容器启动/就绪；SIGTERM drain 退出 0；SIGKILL/重建恢复；`/healthz` 与 `/readyz` 语义验证 |
| HTTP/SSE API（认证/作用域、幂等/冲突、SSE 快照/重连、命令 allowlist） | **PASS** | 真实 HTTP/SSE 驱动；A Token 跨实例 401；附件跨实例 404；重复启动同 home 被拒绝 |
| Chat（多轮对话、流式输出、客户端断开后继续、重连快照） | **PASS** | 真实 Provider 容器内执行；SSE 断开/重连与 Snapshot 验证 |
| Goal（目标驱动、完成声明、真实测试） | **PASS** | 真实 Provider Goal 任务修改代码并通过容器内测试 |
| Plan（计划展示/确认） | **NOT_TESTED** | 本轮容器业务验收未单独触发 Plan；不计 PASS |
| Context Compaction（上下文压缩） | **NOT_TESTED** | 本轮未在 Linux 容器内单独验收压缩；不计 PASS |
| Memory（跨会话记忆/自动捕获/持久化） | **PASS** | 容器探针捕获模型调用被触发（2 次）且 `/data/memory` 持久化文件生成；P3 真实 Provider 运行期 `/data/memory` 持久化目录存在并在容器重建保留；未对观察质量做评分 |
| Tools（read/write/edit/command） | **PASS** | 文件读写/编辑与 shell 命令在真实编码任务中执行；`.git`/`AGENTS.md`/`.leveler` 保护在受限模式验证 |
| 内建编译/测试工具链 | **OPTIONAL** | 标准镜像精简、不内置且不自动下载；显式工具链变体（build-essential + python3）完成真实构建/测试验收 |
| MCP（stdio/Streamable HTTP 工具） | **NOT_TESTED** | 本轮 Linux 容器未执行 MCP 真实会话验收；不计 PASS |
| Skills（定义加载/信任包） | **NOT_TESTED** | 信任存储位于持久 home；本轮容器未单独验收技能交付/信任；不计 PASS |
| Sub-Agent / Delegation | **NOT_TESTED** | 本轮容器验收未覆盖子 Agent 并发与结算；不计 PASS |
| Permission / Approval（V2 Assisted、RequestApproval、审批 allow/deny、drain 中审批） | **PASS** | 受限写围栏 + 受保护路径 fence；真实 HTTP 审批允许/拒绝；drain 期间审批完成；Full/Auto 默认关闭 |
| Linux 执行隔离（bwrap、用户/挂载/PID 命名空间、seccomp、控制面隐藏、子进程环境清理） | **PASS** | 非特权容器内 bwrap 工作；PID 不暴露外部进程；secrets/sockets 隐藏；环境无 Provider 凭据；明文 key 启动拒绝 |
| Provider / Model（真实 Provider 请求、模型列表/配置） | **PASS** | 真实 Provider 在容器内完成多轮编码任务；`/v1/models` 列出真实模型；Provider key 仅存于容器环境变量/请求头 |
| 运行中模型切换 | **NOT_TESTED** | 已验 `/v1/models` 与配置模型；运行中切换接口本轮未单独验收；不计 PASS |
| Execution Host（命令执行宿主、取消、子进程回收、tini PID 1） | **PASS** | 命令工具与 background=true 后台任务经 Execution Host 执行；HTTP cancel 后台任务后快照状态 cancelled 且无副作用；前台工具取消到达非运行终态；PID 1 为 tini；容器停止回收进程 |
| 后台任务（Background Task/PTY 后台） | **PASS** | 容器探针：background=true 经 Execution Host 并发启动并写工作区；HTTP `POST /v1/sessions/{id}/background/{task_id}/cancel` 两个任务均 202，快照转 cancelled，取消任务副作用未发生；前台命令取消见 P3；Linux 宿主修复后回归验证 launcher 退出但仍有后代时保持 PID namespace/任务运行，并在进程组仍存活期间报告 launcher 退出；PTY 后台交互未在容器单独验收 |
| Browser Use | **OPTIONAL** | 标准镜像不含浏览器；`/v1/capabilities` 如实报告 browser unavailable；显式浏览器变体/依赖未在 R3 内验收 |
| Computer Use | **UNSUPPORTED** | Linux 平台不支持模型工具（`/v1/capabilities` 报告 `supported:false, platform unsupported (linux)`）；不以桌面/外部 CLI 冒充 |
| Schedule（定时自动化） | **OPTIONAL** | 容器内 `schedule.resident_dispatch=false`，`/v1/capabilities` 报告 backend unsupported；Linux 无 OS wakeup；unattended AutoApprove 与 Server 策略冲突；外部系统通过 HTTP 触发普通任务为 **PASS** 的外部调度路径；进程内常驻派发留待独立任务 |
| Session Recovery（SIGTERM/SIGKILL、容器重建、Workspace/Session 恢复、未知副作用不重放） | **PASS** | 持久卷重建后 Session/文件/Git 保留；SIGKILL 中断任务非 running；已执行外部副作用仅一次 |
| 直连用户 Shell / 交互终端（`!command`/PTY） | **UNSUPPORTED**（HTTP 有意不暴露） | Server HTTP 不暴露 trusted-local 直连执行；本地 CLI/TUI/Desktop 行为不变；容器运维可用 `docker exec`（非 API 能力） |
| 自更新（Updater） | **UNSUPPORTED**（容器不启用） | 镜像不可变，升级由外部编排替换镜像；不自动更新 |
| Native Actions（邮件/日历等） | **UNSUPPORTED**（Linux 无平台 provider） | 平台能力限制；不作为 Server 容器能力 |
| 明文凭据配置 | **PASS（拒绝）** | Server 启动拒绝 Provider/`[web.search]` 明文 `api_key` 且不回显；要求 `api_key_env` + 运行时环境注入；本地 CLI/TUI 兼容不变 |
| 多实例扩缩容/隔离/独立恢复 | **PASS** | A/B/C 并行真实任务、D 无中断扩容、B 优雅缩容、A 持久卷重建恢复、跨实例 Token/Session/附件负向验证；共享可写 Workspace 为部署违规且有文档警示，不提供分布式锁 |

> 说明：本矩阵只陈述 R3 Linux 容器实际验收范围；未执行项保持 NOT_TESTED/OPTIONAL/UNSUPPORTED，未用 macOS 或本地进程结果代替。详细证据与原始日志位于内部 R3 验收记录（不进入公开源码树）。