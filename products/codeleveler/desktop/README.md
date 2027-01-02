# CodeLeveler Desktop

桌面客户端目前需要从源码运行，正式发布包仍只包含命令行程序。

## 启动

需要 Rust、Node.js、npm 和 Git。在仓库根目录执行：

```sh
cargo build -p leveler-cli --bin leveler
cd products/codeleveler/desktop
npm ci
npm start
```

默认使用 `target/debug/leveler`，也可以用 `LEVELER_BINARY` 指定二进制的绝对路径。先通过 `leveler login` 配置模型；桌面端沿用已有配置。

## 可以做什么

- 创建、继续、搜索、置顶、归档和恢复会话，切换模型与权限。置顶会话集中显示在「置顶」分组，原分组不再重复显示。
- 会话菜单支持永久删除。确认后由 Runtime 清理会话记录，存在运行中任务时会拒绝删除。
- 侧栏默认按「分区 → 项目 → 会话」显示。「临时会话」固定在最上方，收纳未选择项目的会话。临时会话也会保存历史。原有项目自动归入「默认分区」。
- 新建临时会话在第一次发送后获得独立工作目录。默认位于系统文档目录的 `Leveler/YYYY-MM-DD/chat-<会话 ID>/`。Agent 可读写文件并运行前台命令，默认把交付文件放在 `outputs/`。点击会话里的「打开输出文件夹」即可找到文件。重启、归档或删除聊天后，工作目录里的文件仍由用户管理。设置 → 存储管理可更改新会话的存放位置。
- 点击侧栏标题旁的「＋」新建分区。新分区排在所有分区的最上方，已有分区的相对顺序不变。分区旁的「＋」添加本地项目，项目和「临时会话」旁的「＋」分别新建对应会话。点击名称展开或收起。分组、显示名称和折叠状态保存在当前桌面配置中，不改变磁盘路径和会话的执行目录。
- 拖动分区标题可以上下排序。把项目拖到另一个分区的标题上可移入该分区，也可以拖到目标项目的上半行或下半行，插到它的前面或后面。临时会话固定在顶部。
- 通过项目菜单重命名、移至其他分区或移除项目。移除后文件和会话保留，可在平铺视图或搜索中打开会话，重新打开文件夹可恢复项目。删除自建分区时，其中的项目移回默认分区。重启后首次使用没有会话记录的项目时，需重新选择原文件夹确认访问。
- 查看工具执行、文件改动、计划、后台任务和会话轨迹。
- 「消息」视图在执行中显示进度和工具操作。回合完成并给出最终回答后，中间说明和操作默认收起。点击「用时」可展开或收起这一轮的过程，缺少耗时的历史记录显示「执行过程」。已展开查看的详情会保持展开，等待审批、等待回答和中断时仍显示原有内容。没有中间步骤时直接显示回答。
- 回答操作栏按本地时区显示历史消息的记录时间，例如“10月23日 13:43”。时间来自 Runtime 保存的事件；旧 Runtime 或缺少记录时间的历史不显示日期，不用打开会话的时间代替。
- 处理审批、回答问题、取消任务，关闭后恢复会话。窗口可见时，侧栏会刷新正在运行或等待处理的后台会话。旧版或离线 Runtime 无法确认实时状态时，状态点显示「?」。查看目录不会启动这些 Runtime。
- 首页打开或关闭访问模式菜单不会创建会话。选定模式后创建会话，等待 Runtime 确认权限。
- 启动时不会自动检查更新。输入 `/upgrade` 或首次进入设置的「通用」页面可检查版本。
- 创建和管理自动化任务，授权后运行并查看执行记录。
- 从工作区文件预览选择“引用到消息”，把相对路径加入草稿。Agent 按当前权限读取文件。图片可通过输入框的“添加图片”发送给支持视觉的模型。
- 粘贴疑似凭据时在审查中选择安全接管或明文发送；命令菜单可安全粘贴凭据，消息中的 `[secret:…]` 引用可撤销。接管后的值由 Runtime 会话级保管，桌面不持久化明文。
- 没有会话时可先选择模型：打开、浏览或关闭选择器不会创建会话；首个会话按所选模型创建。
- 在模型设置顶部更换新会话的默认模型。服务商详情默认收起，展开后可查看模型与连接配置，或测试连接。
- 在输入框键入 `/` 可浏览当前可用的常用命令，继续键入命令名可搜索，`/help` 可浏览桌面命令。方向键选择，Tab 补全，Enter 执行，Esc 收起菜单并保留输入。选中暂不可用的搜索结果可查看原因。
- `/context` 查看上下文占用、有效输入容量和压缩状态，`/usage` 查看最近一次模型请求的 Token 用量。点击输入框下相应的统计也可打开明细。占用低于 1% 且大于零时显示「<1%」。压缩或 Runtime 重启后，点击统计可查看说明并刷新。若暂无计量，下一次模型请求会重新统计。
- 输入区的执行模式菜单可新建或切换会话的对话 / 计划 / 目标模式。模式由 Runtime 的会话记录确认；切换只影响之后的回合，Goal 结束或取消后 Runtime 可自行回到对话。`/goal <任务>` 在输入框仍按 Runtime 的 Goal 语义执行。
- 设置 → Agent 与技能可查看 Runtime 发现的 Skills：名称、来源、范围、位置、可用/未信任/已禁用/无效状态和定义内容。输入 `/技能名 [参数]` 由 Runtime 加载；未信任技能只在 Agent 实际使用时请求授权，未使用时不会弹出提示。`AGENTS.md` 是 Runtime 的默认项目上下文，不是信任对象。
- 宽屏会话有计划、文件改动、附件或运行中的任务时，右侧自动显示摘要。点击标题栏的摘要按钮可收起，应用按会话记住选择。窄窗口或已打开工作区时，按钮可临时展开摘要，按 Esc 收起。
- 从标题栏打开右侧工作区，通过「+」搜索项目文件、输入网址或打开侧边聊天、变更、终端和页面。切换标签或收起工作区会保留运行中的终端。结束终端请关闭对应标签。
- 在设置 → 存储管理查看各类占用、预览并执行安全清理，并快速找到占用最大的五个会话。打开「管理全部会话」可搜索标题、按工作区或归档状态筛选、分页查看、导出当前保留的 Markdown 对话文本，或在确认后删除选中的会话。已压缩的内容可能只有摘要。工作文件由用户单独管理，可通过「打开存放位置」查看。
- 输入框支持 `!command`：普通命令直接执行并显示输出、退出码和停止操作；需要终端的命令进入内置终端，退出后回到输入框。两类命令都不调用模型，终端输入不会持久化。

## Bots

选择项目后点击「Bots」旁的「＋」，选择「新建 Bot」。直接创建通用助手，或填一句职责，例如“检查当前项目最近的变更并列出风险”。名称可改。创建后进入对话，首次执行前可在标题栏打开设置，查看指令、模型、权限、工具、技能、MCP 和知识空间范围。创建默认使用配置中的模型和受限权限。

在普通会话输入区选择「交给 Bot」，核对文字和收件人。确认后文字追加到目标草稿，需要你主动发送。返回箭头可回到原会话。「查看全部」可找回其他项目和已暂停的 Bot。打开任务卡片可在右栏核对执行、文件和验收结果。独立工作区中的文件并不表示主项目已经收到改动。

Bot 和群组共享置顶、最近访问和快捷列表。「Bots」右侧的数字汇总可访问的待处理事项，折叠后也能点击。单行数字按对象筛选。群组执行的同一请求只计入群组一次。审批与澄清在原会话处理。「自动化任务」可按执行对象筛选。关联计划需在所属 Bot 中管理，定时执行需显式授权。

## Bot 群聊与协作

在侧栏「Bots」旁点击「＋」，选择「创建群组」，勾选同一项目中的 2–12 个活跃 Bot。新群默认使用「手动指定」。点击输入框上方的「@选择回复成员」，也可以在空输入框键入 `@` 后选择。发送前先核对成员名，同名成员会显示 ID 末六位。每个成员在每个群内有独立的会话和草稿，切换成员时草稿保留在原会话。群聊共享近期文本，私聊独立。

点击聊天区上方的群名可调整成员、群内职责和协作模式。「自主协作」允许成员向其他成员交接任务。「负责人协调」需要明确选择一位负责人，仅负责人可以发起交接。切回「手动指定」并保存即停止新交接。修改成员、职责、负责人、协作模式或解散群组时，宿主会请求取消仍由 Bot 管理的活动交接 Worker。已接管的 Worker 不受影响。点击群聊底部的协作记录可查看所属任务、接收成员和执行结果，也可单独请求取消仍在运行的 Worker。

展开「每个新任务的协作预算」可设置请求数、Token 和时长阈值。设置只影响新任务。协作记录中的任务用量覆盖主会话对应的工作和归属该任务的 Worker，同一任务的多条记录共享这一用量。宿主按已记录用量判断是否停止，在途请求可能使实际用量超过阈值。

## 侧边栏终端

- 在设置的「外观」中展开字号选项，可以调整终端字体、字号和 GPU 加速。默认字号 14px，已有字号设置会保留。WebGL 不可用时自动切回 DOM。
- 在终端按 ⌘F（Windows / Linux 用 Ctrl+F）搜索。支持正则表达式，Enter / Shift+Enter 切换结果，Esc 返回终端。按住 ⌘ 或 Ctrl 单击网址或工作区文件路径，例如 `src/main.rs:42`。相对路径从会话工作区根目录解析。
- 选中输出，点击底栏星形按钮，可以编辑内容、复制、添加引用或请 AI 分析。通过凭据扫描后，确认的文本才会加入当前草稿，需自行发送。请先移除隐私信息。命令运行和退出不会自动调用模型。
- 已输出 OSC 133 或 633 命令边界的 shell 可显示最近退出码。zsh 和 Bash 可在「终端操作 → 启用命令识别」查看临时脚本，在空白提示符处填入并按回车启用。只影响当前 shell，不修改启动文件。命令运行中有交互输入、使用全屏或输出已滚出缓冲区时，请改用手动选区。退出码来自 shell 标记，仅供参考。
- 「调回上一条命令」使用 shell 的上箭头历史记录。已结束的交互式 `!命令` 可重新填入空白输入框。请核对内容后自行按回车执行。


## MindSpace 独立知识工作区

点击左侧「知识空间」或菜单「MindSpace → 打开 MindSpace 知识空间」（`⌘⇧M` / `Ctrl+Shift+M`）会打开独立的 MindSpace 原生窗口，不再占用聊天窗口。再次触发会聚焦已有窗口；关闭聊天窗口不影响正在使用的 MindSpace，关闭 MindSpace 后聊天和会话继续保留。正常退出应用会提示 MindSpace 未保存草稿，并在重启后恢复标签页和草稿；草稿仍需通过受控保存写回 Vault。

首次进入可直接创建或打开知识空间，无需新建聊天会话。使用默认记忆设置时，首次通过 `/remember` 保存笔记或自动提取到有效记忆也会创建空间。默认笔记目录为 `~/Documents/leveler-mindspace`，状态目录为 `<LevelerHome>/mindspace`。创建时指定名称和两个独立的空目录，分别保存笔记资料与本地数据库。打开已有知识空间时请选择原来的两个目录。已初始化但未启用（`enabled = false`）的空间会显示为“已找到知识空间”，可只读打开浏览，或通过「设置与维护 → 备份与切换」的正式预检流程启用记忆。主窗口「设置 → 存储管理 → 知识空间 → 配置存储路径」和知识空间「设置与维护 → 存储路径」共用同一入口。切换空间不搬迁文件。终端可运行 `leveler mindspace tui` 或在 TUI 内输入 `/mindspace`，两端共用全局配置。

MindSpace 窗口使用独立最小权限 preload，只通过主进程共享的 Runtime Bridge 与既有类型化协议访问知识权威，不直接读取 SQLite 或写入 Vault。窗口布局、编辑草稿与所选标签分别保存在本地 UI 状态，知识、Revision、CAS、审批和提交仍由 Runtime 负责。工作区包含图标栏、文件树与 Space、多标签编辑/阅读区、右侧关联面板、全局/局部图谱、AI 审核，以及设置与维护次级入口（Token 与成本、备份与切换、健康与设置）。

知识图谱默认收起筛选、颜色组、外观与力度设置。悬停节点可查看标题和直接关系，按住 Alt 或 Option 悬停可读详情。放大可查看更多标题。单击打开笔记，右键菜单可查看局部关系。全局视图最多返回 2,000 个节点和 6,000 条边。抽样时，未显示的路径仍可能存在，可搜索全部笔记后进入局部图谱。搜索最多列出前 30 条命中。布局和配色只影响显示。

Markdown 编辑器由 `src/mindspace/editor-adapter.mjs` 封装本地打包的 CodeMirror 6；PDF 由本地 `pdfjs-dist` 渲染，图片/DOCX/TXT/OCR 与来源跳转均使用真实资料。第三方依赖版本、许可证与体积审计记录见 `THIRD_PARTY_NOTICES.md`，`vendor/codemirror6` 构建脚本为 `scripts/build-vendor.mjs`（`npm ci` 后运行 `node scripts/build-vendor.mjs` 可重建）。

## 图谱性能复验

在仓库根目录执行 `cargo build --locked -p leveler-cli --bin leveler` 后，进入桌面端目录。下面的命令需要已安装的桌面端依赖和 SQLite CLI。只使用专用临时目录。基准会初始化测试笔记并重建临时 Electron 配置，首次生成一万条数据需要数分钟。

```sh
export LEVELER_BENCH_FIXTURES="$(mktemp -d)"
LEVELER_BENCH_SIZES=1000,10000 node scripts/mindspace-graph-ux-v2-1-bench.mjs
LEVELER_LIFECYCLE_OUT="$LEVELER_BENCH_FIXTURES/lifecycle.json" node scripts/mindspace-graph-lifecycle.mjs
```

资源回收验证会在副本上对两种规模各开关图谱标签 40 次，并分别打开和关闭 3 次知识空间窗口。运行前确保没有进程正在写入这些测试夹具。

## MindSpace 验证

在隔离的 HOME/Vault/工作区与本地测试 SSE Provider 下运行真实 Electron、Runtime 和 Bridge 验收：

```sh
npm run build && npm run typecheck && npm run lint && npm test
LEVELER_BINARY=/abs/path/to/target/debug/leveler node scripts/mindspace-setup.mjs
LEVELER_BINARY=/abs/path/to/target/debug/leveler node scripts/mindspace-ui-v1.mjs
LEVELER_BINARY=/abs/path/to/target/debug/leveler node scripts/mindspace-ux-closure.mjs
LEVELER_BINARY=/abs/path/to/target/debug/leveler node scripts/mindspace-attention-complete.mjs
LEVELER_BINARY=/abs/path/to/target/debug/leveler node scripts/mindspace-final-visual.mjs
# 先由 R5 scale benchmark 准备精确 10,000 节点数据集
LEVELER_GRAPH10K_FIXTURE=/abs/path/to/prepared/home/mindspace \
LEVELER_GRAPH10K_REPORT=/abs/path/to/scale-10000.json \
LEVELER_BINARY=/abs/path/to/target/debug/leveler node scripts/mindspace-graph-10k.mjs
```

独立窗口脚本覆盖无会话首次配置与切换、基础验收（独立窗口生命周期、两窗并发、Runtime 断线重连、CAS 冲突、真实 PDF/图片/DOCX/TXT、OCR 对照、全局/局部图谱、审核提交、R5.1 维护入口与响应式浅/深主题截图）、UX 边缘/维护闭环、Attention/Review 完整状态、10k 节点图谱和最终视觉矩阵。首次配置截图可通过 `LEVELER_SETUP_OUTPUT` 指定目录。其余证据分别输出到 `docs/dev/mindspace-ui-v1/evidence/` 下的 `real-electron/`、`final-electron/`、`final-integration/attention/`、`final-integration/graph10k/` 与 `final-visual/`。这些验收不访问真实 Provider、不修改现有 HOME 配置。

历史 R3/R4/R4.1/R5.1 脚本（`r3-mindspace-real.mjs`、`r4-mindspace-real.mjs`、`r41-mindspace-vision.mjs`、`r51-mindspace-desktop.mjs`、`r3-attention-desktop.mjs`、`r3-knowledge-fixture.mjs`、`r4-resource-fixture.mjs`）定位的是已退役的内嵌知识页面 DOM，保留为历史证据，不属于当前必跑入口；真实外部 Provider 与 Obsidian 的专项证据沿用 R5 Final 记录。

## 当前限制

- 会话引用尚未接入；插件系统未开放。Skills 只读取已有文件，不提供商店、自动安装或启用/停用开关；外部修改在下一次刷新/查询时可见，没有文件系统 watcher。反馈会复制到剪贴板并打开 GitHub Issues，由用户自行提交，不会自动上传日志。
- 文件预览暂不支持 PDF 和 Office。工具卡的长输出预览可打开 Runtime 记录的完整结果；大输出与命令流按页读取，引用文件被清理或历史被压缩时明确显示不可用，不会把截断预览当成全文。
- 在 Auto 和 Restricted 下，Agent 请求停止你打开的终端时，你只能选择「允许一次」或「拒绝」。审批只对当前终端实例生效。拒绝后终端继续运行。FullAccess 仍可直接停止终端。
- 内置终端按当前系统用户权限运行，不受 Agent 权限模式的写入和网络限制，也不会请求审批。Windows 上由 Execution Host 通过 ConPTY 提供内置终端（默认 PowerShell）。
- 切换会话期间的后台输出不会补回，任务状态仍会保留。
- 子 Agent 状态可查看，子会话打开和输入暂未接入。
- Windows 原生运行、真实 Electron 窗口/菜单/快捷键、Explorer 打开与定位、内置 ConPTY 终端已验证；Windows 的 Explorer 文件拖放（M05）、macOS 原生全屏和真实输入法长文本尚未验证。

安装命令行和配置模型见[首页](../../../README.zh-CN.md)。

## 开发检查

构建本地 Runtime 后，`npm run test:managed-workspaces` 验证临时会话的工作目录、工具写入、重启和归档。`npm run test:storage` 验证占用统计、安全清理、会话导出和批量删除。两项测试使用隔离的数据目录。

在具备 Python 3 和 POSIX PTY 的环境中，从本目录运行 `node scripts/bot-ux-clients.mjs`。该脚本在同一临时项目中启动 Electron、终端 UI 和 CLI，用本机回环响应验证默认配置、会话接续、编辑、群组、授权和 Worker 审批。运行 `node scripts/bot-ux-navigation.mjs` 检查统一列表及偏好恢复，运行 `node scripts/bot-ux-pending.mjs` 检查群组归属、多项审批、取消及跨端同步。可用 `LEVELER_ACCEPTANCE_OUTPUT` 指定新的证据目录。

在本目录运行 `node scripts/interactions.mjs` 和 `node scripts/background-status.mjs`，可验证当前会话与跨项目后台审批。用 `LEVELER_LEGACY_OWNER_BINARY` 指定尚不支持批量状态查询的旧版二进制，可验证兼容提示。运行 `node scripts/context-meter.mjs` 检查计量、迟到响应和失败重试，运行 `node scripts/home-dialogs.mjs` 检查首页权限选择与键盘焦点。

运行 `npm run build`、`npm run typecheck`、`npm run lint` 和 `npm test`。构建本地 Runtime 后，使用 `npm run test:smoke` 验证会话恢复、归档恢复、图片附件、自动化运行、定时任务列表对齐、定时任务工具卡、定义信任审批和凭据接管。冒烟使用隔离配置、临时工作区和测试专用模型服务，不访问现有会话或外部模型。`npm run test:model-picker` 按真实 HOME/profile 验收模型选择器生命周期，仅创建新的测试会话；`npm run test:modes` 在隔离 HOME 中验收对话/计划/目标三种执行模式（真实 Electron、Runtime 与会话行）；`npm run test:r2c` 验收完整工具输出读取与 Goal 自动续跑边界；`npm run test:skills` 在隔离 HOME 中验收 Skills 发现/详情/显式调用/授权/拒绝/内容变更/跨项目/Full 与 Plan/Goal 边界，`npm run test:skills:dogfood` 在真实 HOME/profile 上验收真实模型使用 Skill；`node scripts/r2b-dogfood.mjs` 在真实 HOME/profile 上跑三种模式与运行中追加指令，仅创建并归档测试会话，需显式设置 `LEVELER_BINARY`。验收脚本通过 `LEVELER_BINARY` 指向当前工作树的独立构建。

自动化的“立即运行”通过调度工具使用 `leveler schedule dispatch --occurrence <id> --follow`：只执行该 run-now 槽位并跟随到终态；不会开启系统后台唤醒，也不会继续派发未来的定时任务。桌面设置中的 Runtime 更新只针对命令行运行时，不更新桌面客户端。
