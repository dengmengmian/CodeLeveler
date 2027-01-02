# 日常使用

[English](USAGE.md) · [文档索引](README.zh-CN.md)

[模型配置](#配置模型) · [会话](#会话与后台运行) · [命令行](#命令行运行) · [审查](#审查) · [排查问题](#排查问题)

## 配置模型

运行 `leveler login` 选择服务商并配置模型。配置保存在 `~/.leveler/config.toml`。官方服务商只需要填 API Key，地址、协议、模型上下文、输出上限、视觉与思考模式都由内置预设提供：

```toml
default_model = "deepseek/deepseek-flash"

[providers.deepseek]
api_key = "sk-..."
```

自定义网关只需再写 `base_url`（协议默认 `openai_chat`，也接受 `openai`）；模型 ID 精确命中内置预设时会继承预设事实，未命中的模型也能直接接入并使用保守的安全默认值。任何字段都可以在 `[models."<id>"]` 中显式覆盖，没写的字段继续继承，`false`、空列表和数值按字面生效。

如果 `models show` 将 `max_output_tokens` 标为 `SAFE_DEFAULT`，显示的数值是保守的请求预算，网关实际输出上限仍未知。可在 `[models."<id>"]` 下设置该路由已验证的 `max_output_tokens`。自定义别名只有在网关确认能力一致时，才适合用 `canonical_model` 指定内置模型的精确 ID。这样可以继承预设，同时保留发往网关的模型 ID。

主对话依次采用会话 `/thinking`、模型 `thinking`、全局 `thinking` 和默认值 `high`。模型的 `reasoning_effort` 只供选择该默认档位的 Harness 调用使用。用 `models show` 查看会话覆盖前的实际档位，用 `doctor` 排查不可用的选择。

模型能力优先级：用户显式配置 > 当前端点 `/models` 返回的能力（缓存在 `~/.leveler/cache/model_capabilities.json`）> 内置预设 > 安全默认值。远端元数据不会改写 Harness 的兼容性/回放契约。用 `leveler models show <provider/model>` 查看最终配置及每个字段的来源；`leveler models refresh` 手动刷新能力缓存；旧版 login 复制进配置的模型事实可用 `leveler config migrate` 预览，加 `--apply` 才会迁移并自动备份（`--restore <备份路径>` 恢复）。

改完配置后，下一轮对话会使用新配置，也可以输入 `/reload` 立即重读。正在执行的回合仍用开始时的模型和服务商。用过 `/model` 手动选模型的会话会保留选择，其他会话跟随默认模型。

如果新配置无效，程序继续用上一版。界面语言等只能在启动时读取的设置会提示重启。

在终端里用 `/thinking high` 调整当前会话的思考强度，`/thinking reset` 恢复配置默认值。可选值为 `auto`、`off`、`minimal`、`low`、`medium`、`high`、`max`，具体支持情况见 `leveler doctor`。默认是 `high`，`max` 使用当前模型支持的最高档，`auto` 使用服务商默认值。

`--deny-network`（旧别名 `--sandbox`）是运行级限制：它禁止 `command` 进程以及网络工具访问网络，Full 权限也不会撤销它。`computer_act` 驱动的桌面自动化运行在进程沙箱之外，**不受**该参数约束；需要保持离线时应避免或拒绝这类动作。后端无法强制断网时会拒绝执行，而不是放开网络运行。

服务商的暂时性故障（连接被拒绝或重置、可重试的超时、429、可重试的 5xx）会自动重试，间隔逐步拉长并带随机偏移，原任务会保留。默认 10 分钟内最多重试 12 次。按 `Ctrl+C` 取消等待。在 `~/.leveler/config.toml` 里可以调整这两个值。

```toml
[retry]
max_retries = 12        # 首次尝试之后的自动重试次数；0 表示关闭自动恢复
recovery_seconds = 600  # 重试（等待与请求执行）的总时长上限，从首次尝试开始计算
```

永久性错误（认证失败、请求无效、会话被拒绝）不会重试。预算耗尽后按可恢复失败报告：任务和已完成的工具结果都会保留，发送新消息即可继续。

### 自定义 OpenAI 兼容服务的模型发现

以 A2Agent 为例，先在 `~/.leveler/config.toml` 登记服务地址和 API Key 的环境变量名，再单独配置要用的模型。

```toml
[providers.a2agent]
base_url = "https://api.a2agent.me/v1"
api_key_env = "A2AGENT_API_KEY"
```

在本地将 `A2AGENT_API_KEY` 设为你自己的 key，不要把真实 key 写入共享配置或示例。
手动配置的模型条目使用 `provider = "a2agent"`，模型 ID 和限制应以所选端点已核实的
信息为准；出现在目录中不代表模型具备某项能力。

列出模型时只请求 `/models`。缺少 `data` 或返回空数组时，列表为空。若 `data` 不是数组，程序会报格式错误。查询失败时，已手动配置的模型仍可选。

## 输入与查看结果

- 回合运行中按 Enter 是追加指令，文本与草稿里的图片会在下一个安全边界一起送达；按 Tab 则把整条图文消息留到当前回合结束后再发。按 Esc 只停止当前执行，已接受但尚未送达的图文消息会保留，并由运行时自动用它开始下一回合，无需重新输入；Ctrl+C 按中止处理，会将这些消息结算为已取消。退出客户端会停止执行，但不会自动开启新任务。
- Agent 主动提问时可以直接输入文字、粘贴图片或选择图片作答；纯图片回答也算有效回答。图片与回答绑定同一个交互身份，提交后由原任务继续执行。
- `/goal` 可以带图片开始目标。运行中把 Goal 切换与图片放在同一条追加里暂不支持，客户端会明确提示并保留草稿。
- 要结束尚未完成的目标，请输入 `/goal cancel`（别名 `/goal clear`、`/goal stop`）。取消会结束任务并取消待投递的输入。只想中断当前执行并保留未送达的输入时，按 Esc。在 TUI 中，这些命令也会取消可恢复的任务，包括已中断的 Chat。没有可取消的任务时只退出 Goal 模式。客户端直接向运行时发送文本命令时，若没有未完成目标，则只退出该模式。仍有未完成目标时，若多个待恢复目标未选定其一，或当前正在执行无关的 Chat，运行时会拒绝取消。请在当前回合结束后恢复要取消的目标，再执行命令。
- Goal 可以要求证明用例实际执行。例如输入 `/goal 运行 go test -json -count=1 ./... 并确认至少一个用例实际执行且通过`，核对登记类型为 `tests_executed`。原有 `tests` 和 `command` 仍只核验命令成功退出。Unix 上，内建前台命令支持独立运行 `go test -json -count=1`，末尾可加 `.` 或 `./...`。宿主从完整的 Go JSON 事件中统计通过的叶子用例，命令、目录和工作区版本必须一致。暂不支持名称首尾含空白的目录。空套件或全跳过不能通过，报告缺失、截断或使用普通 `python3 -m unittest` 等暂不支持的运行器时，实际执行仍未验证。计数依赖工具链和测试程序如实报告。该条件只确认至少一个非跳过用例实际执行并通过，不要求用户逐一列名的每个用例都执行；与通过用例同时跳过的其他用例不单独判失败。
- 当前模型不支持视觉时，带图片的发送会被明确拒绝并保留完整草稿；不会静默丢弃图片，也不会自动改用其他模型。
- 图片折叠出活跃上下文后仍保留在会话历史中。Agent 需要时可启用 `media` 能力，用 `view_image` 的 `ref` 重新查看，或用 `list` 枚举本会话的历史图片；其他会话的图片引用不可用。
- 工作区中的 Skill 即便尚未启用 Skills 能力，也会以名称、作用域和描述出现在可发现列表中；启用该能力后才会出现 `load_skill` 和正文。`/技能名` 仍会交付明确指定的 Skill 正文。
- `Ctrl+R` 搜索输入历史，Enter 放回草稿，不会直接发送。
- `Ctrl+Z` 撤销输入，`Ctrl+Shift+Z` 或 `Alt+Z` 重做。
- 点击工具组摘要行查看执行详情；悬停或用键盘聚焦摘要行时显示展开/收起提示，`Ctrl+O` 打开最新执行，`Ctrl+G` 跳到最终回答。
- 输入 `/技能名` 启用 skill。CodeLeveler 交付流程正文和已校验的参考文件清单，执行时仅向模型返回所请求的参考文件内容。
- 已完成的回复末尾提供 `[Copy Markdown]` 和 `[Copy Text]`，分别复制完整 Markdown 原文和纯文本。可以直接点击，也可以在对话区按 Tab 选择，再按 Enter 复制。
- 空输入框输入 `!` 进入 Shell Mode，Tab 补全命令和路径。
- 命令在 Runtime 持有的真实 PTY 中执行。交互式程序（`sudo`、`less`、`top`、`vim`、读取输入的脚本）可直接使用：执行期间键盘归前台进程，退出后自动恢复界面。输入的字节不会写入会话数据库、日志或模型请求；会话只记录命令、cwd 与退出状态，不保留终端屏幕。每个会话同时只有一个前台用户命令；Agent 回合占用会话时会拒绝 `!command`。
- Desktop 的输入框同样支持 `!command`。普通命令（如 `!pwd`、`!git status`、`!cargo test`）直接执行并显示真实输出、退出码和停止按钮；需要终端的命令（`sudo`、分页器、编辑器、全屏程序、读取终端输入的脚本）打开现有集成终端，退出后焦点回到输入框。两类命令都不产生模型请求；终端输入不会持久化，另一个客户端只能看到命令、cwd、状态和退出码，看不到终端字节。
- `/output` 查看完整本地命令输出，`/copy output` 复制输出。
- 文件写入与编辑在标题行同时显示路径与增删统计（例如 `写入文件  src/main.rs  +9 −0`、`编辑文件  Cargo.toml  +6 −2`；零值使用次级灰色）。默认展开完整真实 Diff，点击编辑头行或按 `Ctrl+O` 折叠 Diff 内容。在 Diff 上拖选复制的是选中源码行（不含行号与 `+`/`-` 标记）；`/copy diff` 复制完整已应用补丁。
- `Ctrl+B` 将运行中的本地命令转入后台，`Ctrl+C` 停止该次命令。
- Windows Terminal 在原生控制台程序里处理 `Ctrl+V` 时会把换行当作 Enter，并把非 BMP Emoji 变成 `?`。在 Windows 上使用 `Alt+V` 直接读取系统剪贴板并按一次粘贴插入，保留换行和 Emoji；`Ctrl+V` 仍可用于图片或单行文本。

点击底部后台任务入口可以查看任务、输出或单独停止任务。Esc 只返回列表；连接后台服务时，关闭终端也不会停止后台任务。

前台命令何时转到后台，取决于你有没有设置 `timeout_seconds`。超时从进程启动时算起。

| 设置 | 行为 |
| --- | --- |
| 未指定超时 | 命令运行满 15 秒还没结束时转到后台，返回 `task_id` |
| 超时不超过 120 秒 | 在这次调用中等待，到了期限就结束命令 |
| 超时大于 120 秒 | 等到 120 秒时将仍在运行的命令转到后台，原来的超时期限继续生效 |

拿到 `task_id` 后，可用 `get_task` 或 `wait_task` 查看最终结果，用 `kill_task` 停止。要直接在后台启动长期服务，设置 `background=true`。用 `background_lifetime` 指定它跟随 Goal、运行时或会话结束，或设为 `persistent`。默认值是 `goal`。

在 Auto 和 Restricted 下，即使是同一会话，Agent 也需要你在受信任的本地交互界面选择**仅允许本次**，才能停止你打开的内置终端。拒绝后终端继续运行。写入冲突不会自动授权停止终端。你可以先完成终端里的工作，再关闭终端释放写入预留。FullAccess 仍无需审批。

工具组摘要显示从实际调度到执行结束的耗时，重连后沿用运行时记录。有可靠计时数据的执行才会显示耗时。权限对话框默认选中**仅允许本次**，按 Esc 拒绝。

## 凭据接管

在聊天里直接给出 API Key、Token 或密码时，CodeLeveler 会先在本地识别，默认不把明文交给模型：

- 高置信度或需要确认的值会打开审查：**安全接管并继续**（默认）、**作为普通文本发送**、**返回编辑**。Esc 永远不发送，原草稿保留。
- 未知格式或自动识别漏掉的值，用 `/secret` 打开掩码输入框。粘贴内容不回显；Enter 接管后会把 `[secret:sec_…]` 引用插入草稿，继续说明要配置到哪里。
- 被接管的明文只进入本会话的运行时 Vault。模型只收到引用，并通过 `secret_apply` 请求 Host 写入工作区的 `.env`（或 `.env.*`）；模型不会从 Vault 或工具结果中拿到明文（写入后的 `.env` 见下一条）。
- 消息里写出的 `.env` / `.env.*` 目标，以及 `FIELD=` 形式的字段名，会绑定这次接管的用途。Agent 只能写入这些目标和字段；请求其他位置时会被拒绝，并应请你先在消息里明确说明。Full 模式不弹审批，但同样不能越过这条捕获授权。
- 选择“作为普通文本发送”是明确的风险决定：明文会进入模型请求和 Provider。本机会话记录仍走既有脱敏；“明文”只代表模型与 Provider 能看到它，不代表它会被重复持久化。
- 审查界面之外的客户端（包括旧客户端、直接 IPC 和 `leveler run`）遇到任何检测到的凭据都会被拒绝，而不是静默放行。`leveler run --allow-plaintext-secrets` 是显式选择明文发送的入口。
- Vault 只存在于当前进程。重启或 resume 后，历史里的旧引用会失效，需要重新提供凭据。`/secret revoke <sec_…>` 可以立即撤销本会话中的某个引用。
- 写入后的 `.env` 是真实明文文件。它能否被其他进程读取或外发，取决于当前权限模式与 sandbox；Full 模式不提供隔离保证。
- 不支持安全接管的客户端（例如 `leveler run` 的纯文本参数）遇到检测到的凭据会被拒绝，而不是静默外发；显式加 `--allow-plaintext-secrets` 才按明文发送。
- 模型 Provider 自身的 API Key 仍通过 `leveler login` 或 `api_key_env` 配置，与本功能相互独立。

## 会话与后台运行

`leveler resume` 继续已有会话。Windows、macOS 和 Linux 均可用 `leveler serve` 保持后台运行；Windows 上它监听仅当前用户可访问的本地 Named Pipe，并可用 `leveler runtime stop` 请求干净退出。

如果持有后台服务的进程异常退出（崩溃或被终止），`leveler tui` 仍可启动：受影响的任务会标记为 `unknown`，启动提示会说明其进程是否仍然存在。此时 CodeLeveler 不会终止或重新执行这些任务；用 `leveler background list` 查看遗留任务，用 `leveler background logs` 查看保留的输出，用 `leveler background journal list` 查看仍未解决的写入预留。无法读取的预留记录会让写入保持 fail-closed；在确认它所描述的进程已经结束后，可用 `leveler background journal quarantine <path>` 将其移出日志（原始记录保存在 `settlement-quarantine/`，不会被删除）。

同一项目的多个 TUI 共用运行时。最后一个界面断开后，运行时会继续处理已有工作。没有活跃轮次、运行时持有的后台工作或本地界面时，开始累计空闲时间，默认连续空闲 30 分钟后自动退出。`LEVELER_DAEMON_IDLE_TIMEOUT_SECS` 可为启动的运行时指定正整数秒数。

如果升级时旧运行时仍在工作，交互式启动会等待安全交接。旧运行时若上报空闲且没有本地界面连接，新版本会核实其进程身份后请求它协作退出：它先停止接收新工作，完成任务后退出；不会取消任务、不会发送信号，也不依赖磁盘上二进制路径或哈希。仍有任务或仍被界面使用时，启动会说明具体原因并继续等待；按 Ctrl+C 可以停止等待。无法核实实例身份时不执行任何接管或终止，并保留安全边界。

客户端与运行时构建一致时，可以继续使用当前版本。若 TUI 重连时提示「运行时版本不匹配」，可按 Ctrl+Q 退出该界面，按退出后显示的 `leveler resume <id>` 命令恢复会话。这个提示表示两个构建不同，同一版本号的不同构建也可能触发。

独立执行宿主在没有活跃任务、没有未决启动意图，且持续一段时间没有请求时会自行退出；运行时正常退出时也会请求它回收。仍持有活跃服务的宿主不会退出，服务跨运行时更新继续运行。`LEVELER_EXECUTION_HOST_IDLE_TIMEOUT_SECS` 指定自回收的正整数秒数，`0` 关闭；默认 30 分钟。

- `leveler runtime status` 查看当前项目的运行实例、构建、任务计数和空闲回收状态。`--json` 输出结构化数据，无法观测的字段为 `null`。
- `leveler runtime stop` 请求运行时在安全空闲时正常退出。存在任务、实例变更或无法验证安全退出时，命令会报告原因并返回非零退出码。

正常退出 TUI 时，程序会取消本会话尚未结束的回合、停止本会话的后台任务并等待清理，其他会话继续运行。断开连接或强制结束客户端时，共享运行时中的任务继续运行。

## 命令行运行

`leveler run "任务"` 默认按 Chat 执行：模型会调查、改文件、跑工具并给出回答。加 `--collaboration goal` 才进入持久 Goal 生命周期，驱动到显式完成。运行 `leveler run --help` 查看参数。

```sh
leveler run "为当前解析器补上空输入的回归测试" --parallel 2 --output jsonl
```

并行运行需要干净且已有提交的 Git 工作区。它创建候选分支和 worktree，提交经过验证的候选，并把成功候选集成到当前分支。候选继承父任务的权限、网络限制、模型步数上限和状态目录。

并行模式在启动前拒绝 `--commit`、`--push`、`--pr`、`--branch`、`--pr-base`。单任务支持通过相应参数交付，文本和 JSONL 模式下交付失败均返回非零退出码。候选建立、执行或提交失败时保留原始错误，并在集成前结束。若 worktree 清理失败，残留路径会出现在警告和持久化记录中，已完成的集成仍保留。

单任务交付会在执行前记录 Git 基线，提交只包含可核验的任务修改。目标已有改动、历史或路径不明确、存在不支持的 Hook、缺少完整内容证据时，需要手工检查。无关文件原有的暂存状态会保留。推送要求目的地唯一，父提交已发布且目标引用未变。结果不明时不会自动重试。本地还有尚未出现在远端分支尖端的提交时，自动推送会停止，避免把这些提交一起发布。远端领先、两边历史分叉、推送地址变化，或安装了 pre-push 钩子时同样停止。已经产生的本地提交和工作区会保留。创建 PR 需要已核验的 GitHub 目的地、指定分支和匹配的 URL。

在已经有提交的仓库中可使用 `leveler run --output jsonl --commit --branch review/my-task -- "更新示例"`。终态事件之前会给出交付结果 `shipping_completed` 或 `shipping_failed`。交付失败时 `error` 为字符串。可选的 `commit_status`、`push_status`、`pr_status` 区分已确认、跳过和结果未知。布尔字段缺失不能视作 false。手动重试前请核对本地 HEAD、索引、远端分支和 PR。进程遭强杀可能留下索引锁，应先检查锁的归属。

Git 明确拒绝目标引用时，`push_status` 为 `failed`。未找到 gh 时跳过 PR，启动失败时 `pr_status` 为 `failed`。创建结果未知时 `pr_status` 为 `unknown` 并省略 `missing_pull_request`，请先核实再重试。

`run` 缺少任务、恢复参数冲突或并行交付参数冲突时返回 2。`memory show --json` 在读取失败时将错误对象写入 stderr，`code` 可为 `invalid_path`、`disabled`、`unavailable`、`not_found`（索引无此记录）或 `read_failed`。

单任务的 `stop_reason` 描述 Agent 执行结果。整体命令以进程退出状态和终态中的 `exit_code` 为准，`shipping_status` 表示交付结果。中断可能返回 130，此前的步骤仍可能已完成。全部交付已确认后，迟到的中断保留既定结果。JSONL 读端关闭可能返回 141，无法保证收到终态。并行模式单独输出汇总事件。参数解析失败可能早于事件流启动。

## 定时自动化

`leveler schedule` 把定义保存在 `~/.leveler/state/schedules.db`。定义属于当前用户，每个定义在它指定的工作区运行（默认是当前仓库）。创建一个每日 shell 运行：

```sh
leveler schedule add --name nightly --command "cargo test" --daily 02:00 --timezone Asia/Shanghai --grant-unattended
```

选择一个动作（`--command`、`--native-action ID` 配合 `--native-input JSON`，或 `--agent-goal TEXT`）和一个触发器（`--at RFC3339`、`--every SECONDS`、`--daily HH:MM`、`--weekly mon,wed --local-time HH:MM`，或 `--cron "..."` 配合 `--timezone IANA`）。其余策略由 `--session-policy continue|fresh`、`--overlap skip-if-running|queue-one|allow-concurrent`（后者要求 `fresh`）、`--misfire skip|run-once` 与 `--misfire-grace SECONDS`、`--timeout SECONDS` 设置。

无人值守的运行需要 `--grant-unattended`；动作会向工作区外发送或修改内容时，再加 `--allow-external-side-effects`。修改动作、工作区、触发器、权限模式或该选择会使授权失效：用 `leveler schedule grant <id> [--allow-external-side-effects]` 为新身份重新授权。Full 权限不能替代授权。

`leveler schedule list|show|update|runs|pause|resume|run-now|cancel|remove` 查看和管理定义。`leveler schedule dispatch` 执行一轮；`--occurrence <id> --follow` 只执行该 run-now 槽位并观察其终态，不会占用其它到期任务，且 `--follow` 必须配合 `--occurrence`；`leveler schedule serve` 在前台持续调度。macOS 上 `leveler schedule enable` 注册 launchd agent，Windows 上注册当前用户的 Task Scheduler 任务；`disable` 与 `uninstall` 移除注册，`status` 与 `wakeups` 报告注册，`doctor` 列出诊断项。Linux 没有唤醒后端，会如实报告；可用 `serve` 或由系统调度器调用 `dispatch`。

TUI 中用 `/schedules` 打开定义列表、详情和编辑表单。Agent 通过 `schedule_inspect` 与 `schedule_manage` 工具执行同样的操作。

### 会话级定时唤醒

需要在当前对话里按间隔继续工作（例如每分钟检查另一个项目的改动并在本对话汇报）时，Agent 使用 `session_schedule` 工具，而不是编写 `while true` 循环。该工具属于 `schedule` 能力包，只能在当前会话内操作，子 Agent 不能调用：

- `create`：给出 `prompt`、`interval_secs`（1 秒至一年），可选 `name`、`expires_in_secs` 或 `expires_at`（二选一，最长一年）。创建不需要无人值守授权；它不会生成 `schedule_definitions` 记录。
- `list` / `pause` / `resume` / `cancel`：查询当前会话的唤醒、暂停、从恢复时刻重新计时，或永久取消。

每次到点由 Runtime 在**原会话**发起一个新回合，沿用该会话的模型、实时权限档位与正常审批流程，不创建新的无人值守权限，也不使用单独的 shell。两次触发之间不调用模型或 shell。会话正在运行回合或存在待处理用户输入时，到点触发以低优先级等待，多个到点槽位合并为之后的一个新回合，不会插入正在运行的回合。计划持久化在用户调度库中，但只在会话打开（有客户端订阅该会话事件流）且未归档时触发：关闭会话停止触发，重新打开会话恢复未过期的计划（对已错过的槽位最多补触发一次）；过期的计划不再触发且不能恢复；删除会话会清理它的计划。会话级计划与独立无人值守自动化分开：后者的 `schedule_inspect` / `schedule_manage`、授权与 OS 唤醒语义保持不变。

## 任务工作台与诊断

`/tasks` 打开一个只读任务工作台，聚合当前会话的目标、子 Agent、后台任务与审查，定时任务定义及最近一次运行，以及全局存储中的全部会话。`Tab` 在“进行中 / 最近 / 全部”之间切换；Enter 进入已有详情页（活动、目标或定时任务页）；`x` 通过运行时取消当前会话中允许取消的任务；`r` 重新读取两个快照来源。会话行会标注快照时间，子 Agent 与后台任务行实时更新。其他工作区的会话在这里只读，因为当前运行时不能打开别的工作区的存储。

`/doctor` 打开结构化诊断：运行时连接、构建、会话有效性与崩溃恢复窗口；配置；Provider 凭据；模型推理配置；MCP 配置；权限档位；沙箱能力；终端能力。每条记录都有稳定 ID、类型化状态（`pass`、`warn`、`fail`、`unknown`、`not checked`、`not applicable`）、真实观测证据和可选的已有操作。`UNKNOWN` 与 `NOT CHECKED` 永远不会显示为通过。`R` 重新执行共享检查；任务运行时也可以打开，且不会调用模型。MCP 的实时连接状态目前没有权威来源，页面会如实标注。`leveler doctor --json` 以机器可读形式输出同一组 finding。

### 子 Agent 独立会话与续聊

每个被委派的子 Agent 在父会话下拥有独立持久会话。打开子 Agent 只读取它真实记录的对话历史，绝不合并父会话内容；system 上下文不会展示，敏感工具参数与结果复用与父对话相同的脱敏规则。历史与生命周期事件同时携带归属父会话 ID 与子 Agent ID，兄弟子 Agent、父子会话以及不同会话之间不会串数据。

已结算、带有委派规格与历史的子 Agent 可以在自己的上下文中接收新的用户轮次。续聊复用同一套受限执行器（角色、只读/写范围、模型、审批以及 Bot/会话绑定），不重启父任务，也不重复结算原始委派；父摘要反映子 Agent 的实时活动。续聊提交走公共凭据准入，拒绝空内容、超长内容与 `!command`，同一子 Agent 同时只允许一个活动中的续聊。取消只请求当前令牌，直至该轮实际退出才释放占用；崩溃遗留的 open 激活报告为 lost/unknown，不会伪造为 cancelled。没有独立会话历史的旧子 Agent 保持只读。Bot 会话中的子 Agent 走同一公共路径与 Bot 会话栅栏。

## 原生动作与桌面操作

`leveler native capabilities` 报告 macOS 的 Mail 或 Windows 的 Outlook 是否已安装、正在运行、已登录，以及是否允许被自动化。`leveler native action` 不经过模型执行一个确定性动作：

```sh
leveler native action --action mail.draft.create --to you@example.com --subject "周报" --body-file report.txt
```

动作包括 `mail.draft.create`、`mail.send.open_ui`、`mail.send.submit` 和 `mail.sent.check`。超时或无法识别的结果会报告为 `unknown`，不会重试。macOS 需要目标应用的自动化权限；未解决的授权弹窗会报告为 `unknown`，而不是替用户假设答案。

[Leveler Computer Use](../products/leveler-computer-use/README.md) 可独立运行。随包安装时，外部客户端可启动 `leveler computer-use mcp`，也可直接启动同目录的 `leveler-computer-use mcp`。两者使用调用者的系统权限，只连接可信客户端。Linux 上的独立组件提供 X11 和按需启用的 Wayland 支持。下文描述 CodeLeveler 的模型工具。

在 macOS 15 及以上，`computer_record` 可以启动、查询、停止或取消本地无声 MP4 录制。启动时明确指定目标、时限和新文件路径，后续控制使用原会话的录制标识。取消会丢弃未发布的输出。已配置 Leveler Companion 时，录屏和截图使用同一份屏幕录制授权。视频不会自动发送给模型。录屏最高 60 帧/秒，实际帧率随画面变化和系统负载而变。桌面上的默认 AI 光标是带白边的黑色短箭头，周围有淡蓝色柔光。内置整屏录制使用经典黑白长尾箭头，不带蓝光。单窗口录制只采集目标窗口，不包含独立的 AI 光标浮层。

先用 `computer_observe` 获取窗口 ID，再用 `computer_verify` 检查窗口或控件状态。例如，若窗口 ID 为 42，传入 `{"window":42,"expect":[{"window":{"exists":true}}]}`。也可在窗口操作的 `computer_act` 参数中加入 `"verify":{"expect":[{"window":{"exists":false}}]}`，检查操作后原窗口是否已关闭。只有 `satisfied` 表示预期已确认。`unsatisfied` 表示预期未满足，`unknown` 表示证据不足。验证结果与动作执行结果分开返回，验证失败不会自动重做动作。

面向模型的工具是 `native_capabilities`、`native_action`、`native_verify`、`computer_observe`、`computer_act` 和 `computer_verify`。桌面操作在 macOS 需要 App 控制与屏幕录制权限（Windows 使用 UI Automation）；macOS 27.3 及以上的 App 控制可能仅覆盖指定 App，可用性状态会如实报告部分授权。权限状态在调用时报告，每个观察引用在动作前都会对实时界面重新校验。只有编译进对应平台后端时这些工具才会出现；Linux 两者都没有。

macOS 的 Leveler Companion.app 集成桌面操作、通知提醒和邮件自动化。含 Companion 的安装包会自动部署它。安装脚本放在 `~/Applications`，Homebrew 放在该版本的 `libexec`，桌面版放在应用包内。会话工具和 `leveler computer-use` 优先使用随包的 Companion，也能发现用户或系统的“应用程序”目录中的安装。普通对话和 `leveler computer-use availability` 不会弹窗。首次实际操作桌面时若缺少 App 控制或屏幕录制权限，会按系统首选语言显示中文或英文引导。macOS 27.3 及以上在“系统设置”→“隐私与安全”→“系统与App保护覆盖”里点 + 选择 Leveler Companion，可按需只允许指定 App，或选择“绕过系统保护”允许控制所有 App；屏幕录制仍在“录屏与系统录音”中开启。旧版 macOS 继续使用“辅助功能”。使用同一份 Companion 的客户端共用授权。也可运行 `leveler computer-use setup` 主动检查。通知和邮件授权按需申请。

macOS 普通「替我审批」聊天中，内置桌面工具按系统授权执行，CodeLeveler 不逐次弹窗。会话的显式审批规则、Plan 和只读限制仍然生效，启用 `--deny-network` 时沿用原有桌面审批规则。

## 接续 Claude Code 或 Codex 会话

在 TUI 中，`/resume-claude` 与 `/resume-codex` 列出当前工作区的本机会话；直接给出会话 ID 可跳过选择器。CodeLeveler 只读访问源存储，为选中的记录新建一个 CodeLeveler 会话，并带上简短的任务和结束状态。工作区不一致时会在导入前提示。旧会话说「已完成」的事项，要对照当前工作区重新核实。模型可以用 `foreign_session_history` 工具读取原始对话。

## 浏览器与搜索

浏览器自动化会只读发现系统已安装的浏览器候选，并自动选择合格候选：Chrome、Edge、Chromium，以及通过真实 CDP 验证的其他 Chromium 兼容浏览器（例如 Brave）。普通用户无需编写 `[browser]` 配置；首次使用或“测试连接”时会在隔离临时 Profile 中验证协议与能力，结果按可执行文件身份缓存，程序升级或替换后自动失效。

`[browser].default` 仍支持 `chrome` / `edge` / `chromium` / `safari`，也可以填写手动配置 id 或发现候选的稳定 id。Safari 需要打开 Remote Automation 且保持显式启用，并且没有控制台、页面错误或网络检查能力。

高级用户可以手动添加便携或未注册的浏览器；Desktop 的“添加浏览器”会选择应用或可执行文件，配置写入 `[[browser.custom]]`：

```toml
[browser]
default = "my-browser"

[[browser.custom]]
id = "my-browser"
name = "My Browser"
executable = "/Applications/My Browser.app/Contents/MacOS/My Browser"
```

`executable` 必须是不带命令或参数的绝对路径；保存默认和添加/移除配置从下一回合生效，无需重启 Runtime，移除配置不会删除浏览器应用或 Profile。Settings 中可对候选执行“测试连接”（隔离 Profile、可取消、不读取真实用户资料），Desktop 与 CLI 使用同一发现/验证路径。CLI 可使用 `leveler browser list`、`leveler browser rescan`、`leveler browser test <candidate-id|product>` 查看候选、诊断和受控测试，均不会启动无用浏览器进程。

### 浏览器环境

每个 Agent 会话（包括每个子 Agent）在首次使用时按需获得独立的临时 Browser 实例和临时数据目录；全程不使用 Browser 的会话不会启动浏览器进程。命名持久环境是独立概念，可在「设置 → Agent 与技能 → 浏览器环境」或 CLI 中管理：

```sh
leveler browser profiles create --name Personal --browser chrome --mode headless --kind persistent
leveler browser profiles list       # 配置、实时占用与旧版数据提示
leveler browser profiles show Personal
leveler browser profiles update Personal --name "Personal QA" --mode headed
leveler browser profiles set-default ephemeral
leveler browser profiles open Personal --headed    # 用户手动登录；关闭窗口即结束
leveler browser profiles open Personal --headless
leveler browser profiles remove Personal           # 只移除配置，保留磁盘数据
leveler browser profiles delete-data Personal --confirm  # 只删除受管理数据
leveler browser profiles enable-legacy --project <project-key> --browser chrome  # 原位启用旧版数据
```

修改显示名称不会改变稳定 id（`prof_…`）。受管理数据位于 `<home>/browser/`，由真实 OS 文件锁保证独占；同一持久环境在 CLI、Desktop 和 Agent 会话之间只能有一个持有者，第二个使用者会收到 `ProfileBusy`，且不会关闭已有浏览器。移除配置不会删除数据（包括旧版项目 Profile）；显式删除数据必须带 `--confirm`，且不会触碰旧版目录。历史项目 Profile 原位保留，不会被自动导入、复制或改名；`enable-legacy` 只是显式引用原目录。

模型工具面仍只有 `browser_tab`、`browser_act`、`browser_inspect` 三个原生工具。`browser_tab` 允许可选 `environment` 参数，值为上述列表中的 Host 颁发环境 id（绝不是路径），用于为当前会话选择已配置环境；省略时沿用会话当前或默认环境。仅 `browser_tab` 接收 `environment`；`browser_act` 与 `browser_inspect` 作用于当前活动环境/标签页，不接收该参数。默认环境是临时隔离环境，普通用户无需配置。会产页面副作用的动作如实报告结果：派发前拒绝为 `outcome: not_sent`，派发后取消、超时或断线为 `outcome: unknown`；动作成功只表示输入已派发，不代表页面或服务端业务完成。Runtime 不会自动重放结果未知的非幂等动作，重试前应先核实页面或服务端状态。

网页搜索需单独配置，与对话模型无关。在 `~/.leveler/config.toml` 中添加：

```toml
[web.search]
provider = "deepseek" # 或 tavily
api_key_env = "LEVELER_SEARCH_API_KEY"
max_results = 5
timeout_ms = 15000
```

可以在启动 CodeLeveler 前设置对应环境变量，也可以在本机 `~/.leveler/config.toml` 的 `[web.search]` 中写入 `api_key = "your-search-key"`。非空的 `api_key` 优先。如果省略 `api_key` 或只填空白，CodeLeveler 会读取 `api_key_env` 指定的变量。省略 `api_key_env` 时，DeepSeek 默认使用 `DEEPSEEK_API_KEY`，Tavily 默认使用 `LEVELER_SEARCH_API_KEY`。`[web.search]` 独立于对话供应商启用搜索。

`leveler config show` 显示解析后的供应商、API 基础地址和凭据状态，Key 的值会隐藏。`leveler doctor` 提供 `config: web search` 检查项。在受限命令中，两者都会标明看到的是沙箱内的配置。界面链接使用系统默认浏览器。

## MCP 服务

CodeLeveler 可以直接调用 MCP 服务的工具。stdio 是本机程序；Streamable HTTP 是 `http://` 或 `https://` 地址。两种工具都显示为 `mcp__<服务名>__<工具名>`。某一个服务连不上时，其他服务和本地工具仍然可用。

stdio 配置与以前相同：

```toml
[[mcp_servers]]
name = "filesystem"
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]

[mcp_servers.env]
GITHUB_TOKEN = "GITHUB_TOKEN"
```

`env` 的值是环境变量名，不是密钥本身。

Streamable HTTP：

```toml
[[mcp_servers]]
name = "devorder"
transport = "streamable_http"
url = "http://127.0.0.1:8081/mcp"

[mcp_servers.headers]
X-API-Key = "DEVORDER_MCP_API_KEY"
```

也可以运行 `leveler mcp add devorder --url http://127.0.0.1:8081/mcp --header X-API-Key=DEVORDER_MCP_API_KEY`。Bearer 用 `--bearer-env SOME_TOKEN` 或 `bearer_token_env = "SOME_TOKEN"`，发出去的是 `Authorization: Bearer <值>`。请求头的值同样是环境变量名。不要把令牌写进 URL。HTTPS 会校验服务端证书。目前不支持 OAuth 2.1。只接受 OAuth 的服务无法用静态 Bearer 配置接入。

`leveler mcp list` 显示传输方式、地址和请求头名称。`leveler doctor` 会在引用的环境变量未设置时给出警告。工具页在调用发生后显示该次调用；连接状态写在日志里（`MCP server connected`，含协商到的协议版本和工具数量）。

## 审查

在终端界面输入 `/review`，可以手动发起只读审查。每次审查有独立的 ID、预算和持久化报告，也可以单独取消。该功能在 v1.0.27 之后加入，见[版本历史](../CHANGELOG.zh-CN.md)。

### 选择审查范围

单独输入 `/review` 会打开范围选择。默认只看当前任务已接受的交付和该交付改过的文件。也可以在命令里直接指定范围，再写想重点检查什么。

```text
/review 检查支付模块的安全边界
/review @workspace 检查当前未提交改动
/review @project 检查整个项目
/review @session <session-id> 分析这次执行过程
/review @commit <rev> 检查这次提交
/review @branch <base> 检查当前分支相对 base 的提交
/review @path src/a.rs,src/b.rs 检查这两个文件的边界
```

在审查重点前加 `@model provider/model` 可指定本次模型。用 `/review cancel [review-id]` 停止正在运行的审查。

### 审查使用的证据

审查从你的原始需求、后续补充和指定的改动开始。有差异可读时，程序会预先收集有限数量的改动符号和跨文件调用位置，也会提供项目文档入口。启用跨会话记忆时，审查还可以通过只读的 `memory_search` 查相关笔记，并用当前源码核对。

- 审查会话时，`session_history` 只能读取选定会话。它可以分页查看消息、回合结果、工具调用、模型调用的耗时和 token、需求变更及检查点。普通回合没有这个工具。
- 查符号和引用时可直接用 `find_symbol`、`read_symbol`、`find_references`、`diagnostics`。审查用进程内扫描，无需启动语言服务器或提前启用能力。
- 审查的执行工具是 `read` 和单一 `command`，与普通 Agent 同一契约；角色上限让工作区在 OS 边界不可写，并禁止后台进程。搜索、列目录和 Git 查询（`grep`、`find`、`ls`、`git log/show/grep/status/diff/blame`）都是普通 shell 命令。
- 审查提交或分支时，程序先把该 revision 检出到隔离的只读仓库；`read` 与 `command` 都以该快照为对象，当前工作区不会被当作该版本的证据。隔离仓库只暴露审查对象及其祖先提交。

### 调查与预算

遇到复杂改动，主审可以用 `spawn_agent` 把问题分给多个调查者。调查者各自读取同一个审查对象，可以并行或在后台工作。它们只能读取审查范围内的材料，不能写文件、启动后台进程、读取凭据、切换 Agent 或继续委派；`command` 与主审一样受只读角色上限约束。每条候选问题会保留来源，主审核对证据后给出一份报告。

主审与调查者共用项目 `limits` 中的 token 和费用上限。整次审查最多 20 分钟，项目可设更短期限。用完预算后，程序停止发起新请求，保留已经取得的证据，并标明没查完的范围。

### 查看审查报告

结束后点对话里的摘要卡或「查看报告」。卡片显示各严重度计数、问题总数和源码是否有变化。重新打开会话仍可查看。若审查期间对象发生变化，报告会标明。

报告会列出发现了什么、实际查了哪些范围，以及环境、权限或工具造成的限制。每条问题可附分类、P0–P3 严重度、置信度、证据、影响、修复方向和复现情况。结论和覆盖范围由审查者通过 `report_review` 提交。审查结果单独记录，Goal 和普通回合的状态由各自的流程决定。

调查者用 `report_finding` 提交的只是候选。主审用 `adjudicate_finding` 逐条采纳（`adopted`）、拒绝（`rejected`）、合并同一根因（`duplicate`），或留作未决（`unresolved`）。正式问题数只统计主审报告的问题和采纳的候选，未决项单独计数。拒绝和合并的记录仍可追查。

`report_review.report` 是报告正文。最后一条聊天消息会单独保存。主审提交报告时，程序会记下它依据的证据版本。之后若有新调查结果、新发现或裁决变化，且没重交完整报告，界面会标明这份报告没覆盖最新证据。

「审查完成」表示审查过程已结束。「已审查」和「未发现问题」记录的是审查者给出的范围和结论。要判断还有哪些地方没查到，可以看报告里的覆盖范围和限制。如果审查停止或取消，已经确认的内容和停止原因仍会保留。

## Server Mode

`leveler server` 以单个独立进程提供版本化的 HTTP REST + SSE 接口，复用现有 Application、Runtime、Session/Turn 状态机、Provider、Tool、权限审批、Execution Host、SQLite 持久化与恢复体系。它不会改变 `leveler serve` 的本地 Runtime Host 行为，也不引入集群控制面、Worker Registry、Gateway 或外部数据库。

```bash
export LEVELER_HOME=/data
leveler server \
  --repo /workspace \
  --listen 0.0.0.0:8080 \
  --token-file /data/secrets/server-tokens.json \
  --model deepseek/deepseek-flash \
  --ready-file /data/ready.json
```

- `LEVELER_HOME` 必须显式且为绝对路径，不再回退到临时目录；`--home` 也有效。一实例独占一个 `LEVELER_HOME`（`<home>/run/server.lock` 独占锁，重复启动快速失败）、一个可写 workspace 根、一个监听地址和一组 token。同一可写 workspace 不能同时挂给两个实例，外部调度系统必须保证独占写入。
- Token 文件必须位于 `<LEVELER_HOME>/secrets/`（非 Full Agent 沙箱遮蔽该目录），权限 0600、属主为当前用户、非符号链接；JSON 格式 `{"tokens":[{"name":"...","scopes":["read"|"write"|"admin"],"token":"<>=32 可见 ASCII 字符>"}]}`。Token 不打印、不写入日志或 ready 文件；轮换需替换文件并重启。SIGHUP 被记录并忽略。
- 默认策略：`FullAccess` 与进程级 `AutoApprove` 关闭；只有部署者显式 `--allow-full-access` / `--auto-approve` 才允许。HTTP 不暴露直连 shell/终端、`Quit`/`ShutdownWhenIdle`、`SetDefaultModel`、诊断/设置/原始工具输出、MCP/定时任务管理、按宿主路径导入附件或明文凭据捕获；`approve_always`/`approve_project` 与 `trust_current_version` 需要 `admin` 作用域。
- 端点、错误码、幂等与版本语义、SSE 重连、drain 行为和兼容策略见 [Server Mode 契约](SERVER_MODE.zh-CN.md)。`GET /healthz` 与 `GET /readyz` 无需认证；其余全部需要 `Authorization: Bearer <token>`，写请求必须携带 `Idempotency-Key`。
- 生命周期：启动先取得 home 锁与单 daemon Unix socket 所有权，完成既有的重启结算、媒体清扫并启动异步 startup recovery，再绑定 HTTP 并原子写 ready 文件（不含 token）。不启用空闲回收。SIGTERM/SIGINT 进入 drain：`/readyz` 立即 503，拒绝创建 Session 与启动新任务（503 `draining`），但继续允许已有任务的审批、澄清、取消、状态查询与 SSE 重连；超过 `--shutdown-grace-secs`（默认 25）后强制 `Quit` 并以非零退出码退出，下一次启动按既有恢复契约收敛，不重放未知外部副作用。
- 定时任务：现有 `leveler-schedule` Dispatcher 的进程内复用评估见 [Server Mode 契约](SERVER_MODE.zh-CN.md) 的「定时任务承载」一节；`/v1/capabilities` 如实报告 `schedule.resident_dispatch=false`，容器内不启动常驻派发，外部系统通过 HTTP API 触发普通任务。详见[容器部署](DEPLOYMENT.zh-CN.md)与[部署能力矩阵](DEPLOYMENT_CAPABILITY_MATRIX.zh-CN.md)。
- Server 启动时拒绝 `config.toml` 中非空的 Provider 或 `[web.search]` 明文 `api_key` 且不回显密钥；部署必须使用 `api_key_env` + 环境变量注入（本地 CLI/TUI 配置行为不变）。HTTP 明文仅用于私网或入口网关终止 TLS 的后端，不提供内建 TLS。

## 排查问题

先运行 `leveler doctor` 检查模型、终端和系统能力；`leveler trace` 查看会话记录。分享记录前请检查是否含有私密内容。

同一模型轮内相互独立的 `web_fetch` / `web_search` 调用可以并发执行，最多同时有 3 个请求在途；结果仍按原始调用顺序返回。整个进程还有更外层的资源预算：所有会话合计最多 8 个请求在途，单会话最多 4 个，同一目标主机最多 4 个，同一搜索供应商最多 2 个并发请求且每秒最多发起 20 次。这些是运行时的资源上限，不是供应商配额；供应商自己的 429 仍是权威的额度信号。等待用户批准时不占用执行许可。若某次 Web 调用在执行前、资源排队或交付阶段等待超过阈值，日志会记录一行 `leveler::web_slow` 阶段摘要。设 `RUST_LOG=leveler_web_latency=debug` 可查看每次调用的完整阶段。
