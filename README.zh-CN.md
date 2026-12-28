<p align="center">
  <img src="assets/brand/codeleveler-app-icon-512.png" width="88" alt="CodeLeveler 标志">
</p>

<h1 align="center">CodeLeveler</h1>

<p align="center">在本地仓库里工作的编程智能体</p>
<p align="center"><a href="README.md">English</a> · <a href="LICENSE-APACHE">Apache 2.0</a></p>

CodeLeveler 在你的本地工作区读取代码、编辑文件并运行测试。你可以在终端里查看工具输出和改动，稍后重新打开会话，也可以通过 CLI 直接执行任务。模型可选 BigModel、DeepSeek、Moonshot/Kimi、OpenAI、Anthropic 或其他 OpenAI 兼容服务。

## 产品质量目标

CodeLeveler 同时追求四项长期能力：**可靠性**（执行、状态、持久化与交付证据和事实一致）、**连续性**（对话、任务、上下文、记忆和能力自然衔接）、**自主性**（模型自主理解、规划、发现能力并完成任务）和**效率**（在不降低质量、安全和上下文完整性的前提下减少无效消耗）。模型负责语义理解与执行决策，Harness 提供可靠的事实、权限、安全和持久化环境。完整定义与验收维度见[产品质量目标](docs/PRODUCT_QUALITY.zh-CN.md)。

## 安装

[Leveler Computer Use](products/leveler-computer-use/README.md) 随支持它的 CLI 和 Desktop 安装包交付。可用 `leveler computer-use --version` 核对组件。只需要本地桌面工具时，可独立安装并运行 `leveler-computer-use mcp`。系统权限需由用户授予。

macOS（Apple Silicon 或 Intel）与 Linux x86_64 可以用安装脚本。脚本会校验下载包的 SHA-256。

```sh
curl -fsSL https://raw.githubusercontent.com/dengmengmian/CodeLeveler/main/install.sh | sh
```

默认安装到 `~/.local/bin`，请确保该目录在 `PATH` 中。

也可以使用 Homebrew（macOS、Linux x86_64）：

```sh
brew install dengmengmian/tap/leveler
```

Windows x86_64 请从[发布页](https://github.com/dengmengmian/CodeLeveler/releases)下载对应压缩包，校验附带的 SHA-256，解压后将目录加入 `PATH`。保持 `leveler.exe`、`leveler-confine.exe` 与 `leveler-computer-use.exe` 在同一目录。

Linux 使用受限命令前需安装 `bubblewrap`，例如 `sudo apt install bubblewrap`。

从源码构建请看[贡献指南](CONTRIBUTING.zh-CN.md#本地构建)。

## 快速开始

安装后，配置模型服务商，再从项目目录打开终端界面。

```sh
leveler login
cd /path/to/your/project
leveler
```

试着输入「梳理这个项目的测试入口，然后运行最小的一组相关测试」。用 `/help` 查看界面命令，遇到配置或环境问题时运行 `leveler doctor`。

| 任务 | 入口 |
| --- | --- |
| 查看项目并交互修改 | `leveler` |
| 从脚本或命令行直接执行任务 | `leveler run "找出失败的测试并修复"` |
| 打开已有会话 | `leveler resume` |
| 在终端界面运行带验收条件的目标 | `/goal <任务>` |
| 使用隔离环境自动化网页 | 内置浏览器工具（默认每个 Agent 会话临时环境）或 `leveler browser profiles` |

## 持久 Bot

从桌面端的「Bots」或终端的 `/bots` 打开 Bot。任务、Worker 和自动化共用本地运行状态。新建 Bot 默认不读取知识库，修改已有 Bot 不会自动增加授权。

在桌面端选择项目后，点「Bots」旁的「＋」，选择「新建 Bot」即可创建通用助手，也可以填一句职责。创建后直接进入对话。标题栏提供任务、历史会话和编辑入口。普通会话中选择「交给 Bot」，预览后追加到目标草稿，再主动发送。

Bot 和群组在同一列表中置顶和排序。「查看全部」支持搜索和筛选。点击「Bots」旁的数字查看可访问的待处理事项，包括未在快捷列表显示的对象。点击单行数字只看这个对象的事项。审批与澄清仍在原会话完成。

在终端输入 `/bots`，按 `N` 选择新建 Bot 或群组，用 `/` 搜索、`f` 筛选、`I` 查看全部待处理事项。按 `c` 后直接回车即可创建通用助手并进入对话。也可以填一句职责，用 Tab 修改名称，用 F2 展开高级选项。选中已有 Bot 后，按 Enter 打开对话，按 `e` 编辑配置，用空格打开选择器，按 `s` 单独编辑 SOUL。初次填写的职责会写入 SOUL，之后修改简介会保留已有长期指令。

在 `/bots` 中按 `t` 查看任务、`w` 查看执行记录、`!` 查看选中对象的待处理事项、`A` 打开自动化。也可直接输入 `/bot-tasks`、`/bot-workers` 或 `/bot-automations`，可选填名称或 ID。省略时使用当前 Bot，普通会话会提示选择。重新授权定时规则时，检查无人值守运行和外部操作范围后按 `y` 确认，Esc 取消。

授权无人值守执行前，请先核对 Bot 设置。脚本可用固定的 Bot ID 执行 `leveler bot show <BOT> --json`，把看到的 `config_version` 通过 `--expected-bot-version` 传给 `leveler bot automation create`、`update` 或 `grant`。版本冲突时，请重新核对权限后再授权。省略该参数时，授权使用命令启动时读取的版本。

脚本中使用 `leveler bot create "审查代码" --description "检查测试遗漏和回归" --json`。三端都由当前项目的 Host 解析默认模型、请求批准权限和工具范围。同名 Bot 请使用返回的 ID。

从「Bots」旁的「＋」选择「创建群组」，选择同一项目的 2–12 个活跃 Bot。点输入框上方的成员，或在空输入框键入 `@` 指定本次收件人。终端在 `/bots` 里选群，用左右键选成员，按 Enter 打开，按 `h` 查看近期群消息。每个成员在每个群都有独立会话和草稿。其他成员可以看到近期群聊文本，图片和私聊记录留在原会话。

新群默认手动指定。点群名可编辑成员职责和协作模式，职责留空时沿用 Bot 说明。自主协作允许成员发起任务交接，负责人协调仅允许选定的负责人发起。改名不改变身份。交接只在本群生效，由原任务的隔离 Worker 按所选成员的职责、模型和双方权限交集执行。需要检查具体代码时指定已提交的版本，未提交的修改不会自动进入隔离工作区。Worker 执行结束后仍需核验任务证据。

在 `/bots` 选群后按 `w` 查看协作，用 ↑/↓ 选择交接，`r` 刷新，`t` 查看关联任务，`w` 查看对应 Worker。在任务或 Worker 详情按 `c` 并确认可请求取消。回到群组行按 `p` 再按 `y` 会切换到手动模式并清除负责人。修改模式、成员、职责或负责人会请求取消仍在执行的交接任务，用户已接管的 Worker 除外。

模型可以在群会话中用 `group_inspect` 查询本群成员、职责和权限上限。指定 `member_id` 可查看某位成员，设置 `history=true` 可附带本群近期公开消息。

在当前项目里用 `leveler bot list --json` 查到两个 Bot ID，分别设置 `DEV` 和 `QA`。创建群组后将返回的 `id` 和 `version` 分别赋给 `GROUP` 和 `VERSION`。下面的示例指定开发成员为负责人，并为新任务设置请求数阈值。

```sh
leveler bot group create Release --member "$DEV" --member "$QA" --json
leveler bot group update "$GROUP" --expected-version "$VERSION" --mode leader --leader "$DEV" --role "$QA=Review" --max-model-requests 20
leveler bot group chat "$GROUP" --member "$DEV"
leveler bot group handoffs "$GROUP" --json
leveler bot group show "$GROUP" --json
```

`group show` 的 `task_usage` 按根任务汇总用量。`group update` 还可通过 `--max-model-tokens` 和 `--max-duration-secs` 设置 Token 和时长阈值。已有任务沿用原预算。预算按已观测用量结算，在途请求可能超出阈值。

Worker 只能访问创建时和当前 Bot 授权范围的交集。扩大 Bot 的知识权限不会给已有 Worker 增加权限。只读 Worker 不能写入知识库。

在项目目录运行 `leveler bot list --json` 查看 Bot ID。把 `BOT` 设为该 ID，执行第一条命令后把 `TASK` 设为返回的任务 ID。第二条命令将任务关联到该 Bot 的主会话。等会话写出文件后再提交验收。

```sh
leveler bot task create "$BOT" --title "Report" --accept-workspace-file report.md --min-bytes 6 --json
leveler bot task start "$BOT" "$TASK" --bind-home --json
leveler bot task complete "$BOT" "$TASK" --evidence workspace_file:report.md --json
```

用 `leveler bot worker show --help` 和 `leveler bot automation run --help` 查看用量与终态的查询参数。自动化每次运行最多累计创建 8 个 Worker。需要远程查看时，请参阅 [Server 只读查询](docs/SERVER_MODE.zh-CN.md#65-bot-只读查询与订阅)。

## 权限与隐私

默认 Auto 模式允许日常开发操作，危险操作需要批准。Restricted 采用更严格的资源与授权边界。Full 在 CodeLeveler 层开放文件和网络访问。

会话记录保存在本机。模型请求可能包含工作区内容，并发送给你配置的服务商。查看[安全策略](SECURITY.md)了解权限、数据流向及平台限制。

## 更新

Homebrew 安装用 `brew upgrade leveler`。其他安装方式可运行 `leveler update` 获取稳定版。

Windows 自更新会同时暂存主程序和隔离助手。如果更新意外中断且安装目录里的 `leveler.exe` 缺失，确认更新进程已退出后，在该安装目录运行 `.\.leveler-update.pending\leveler.exe update`，可离线恢复上一套程序。仅使用本机更新器在这个目录留下的文件。

## 文档、帮助与贡献

- [文档索引](docs/README.zh-CN.md) · [日常使用与排查](docs/USAGE.zh-CN.md) · [版本历史](CHANGELOG.zh-CN.md)
- [贡献指南](CONTRIBUTING.zh-CN.md) · [源码目录与职责](docs/ARCHITECTURE.zh-CN.md#目录归属) · [开发代理规则](AGENTS.md)
- [提交问题或建议](https://github.com/dengmengmian/CodeLeveler/issues/new/choose) · [私下报告安全漏洞](SECURITY.md#reporting-a-vulnerability)

## 许可证

[Apache License 2.0](LICENSE-APACHE)。
