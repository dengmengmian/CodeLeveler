# 现状架构审计（专项 A）

> 结论先行：当前原生浏览器是 **App/宿主进程级单例**。一个 `Application` 只有一个 `Arc<Browser>`，内部只允许一个 `Live` 后端/浏览器进程；它是项目级持久 Profile + 进程内共享浏览器，按 `ToolContext.session_scope()`（Agent Session ID）做 Tab 所有权。父/子 Agent 共享同一 `session_scope`，因此共享 active tab 与 Refs；不同 App 进程（如两个 CLI）共享同一 Profile 目录，但没有 Profile 级锁，靠 Chrome SingletonLock 失败。浏览器进程/连接/Tab/Ref/观测全部是内存事实，只有 Profile 目录持久。Capability 激活在普通 Chat Session 里只保存在 App 内存表，进程重启或 `leveler run --resume` 后丢失（R1 观察项在当前源码可复现）。

## 1. 生产调用链（真实源码）

```text
入口进程
  leveler run / leveler resume(TUI) / leveler serve / leveler server / Desktop bridge
    └─ Application::assemble_inner                         products/codeleveler/leveler-app/src/lib.rs:1593
         ├─ LevelerHome + Layout::resolve(repo)            domains/coding/leveler-project/src/layout.rs
         ├─ Layout::browser_profile_dir()                  layout.rs:225
         │    = <LEVELER_HOME>/state/projects/<encoded-repo>/browser/profile
         └─ Arc<leveler_browser::Browser>::new_with_config(env, profile_dir, [browser]配置)   lib.rs:1623-1627
               └─ Browser { live: Arc<Mutex<Option<Live>>>, ... }   capabilities/leveler-browser/src/session.rs:69-82
    └─ Application::compose_tool_surface                  lib.rs:2590
         ├─ Capabilities::with_browser(self.browser.clone())        lib.rs:2618-2621
         ├─ CapabilityDisclosure::for_session(available, permitted,
         │      self.capability_activation_for(session_scope))      lib.rs:3099
         └─ ToolContext.with_session_scope(session_scope)           lib.rs:2660-2663
    └─ BrowserTabTool / BrowserActTool / BrowserInspectTool       domains/coding/leveler-tools/src/tools/browser.rs
         ├─ BrowserSessionId := ToolContext.session_scope()         browser.rs:67-69
         ├─ with_call_authority(context.policy.full_execution())    browser.rs:199-201,392-394,525-527
         └─ tokio::select cancellation -> drop future               browser.rs:79-85
              └─ Browser::navigate_selection / act / snapshot / inspect ...
                   └─ LevelerBrowser::ensure_live -> CdpBackend / WebDriverBackend
                        ├─ CDP: --user-data-dir=<profile_dir>, --headless=new, --use-mock-keychain
                        │        cdp.rs:1563-1577; Target.setAutoAttach cdp.rs:683
                        └─ Safari: safaridriver + WebDriver session, no Leveler profile
                                 webdriver.rs:231
```

Browser 生命周期入口：
- 懒启动：只有 `navigate`（或 act 之前已有 live）触发 `ensure_live`（`session.rs:479`）。`new_tab`/`act`/`snapshot` 不启动新浏览器，只回报 `Unavailable`。
- 显式关闭：TUI/daemon `finish_shutdown`（`interactive.rs:2203-2228`）、headless `leveler run`/`run --resume`/`run --parallel`/eval（`run_cmds.rs:148,220,224,2047`，`eval_cmd.rs:1189`）、Server drain/forced quit 经 `finish_daemon_retirement`/`ClientCommand::Quit` 进入同一 `finish_shutdown`（`server/host.rs:323-360`，`interactive.rs:11645-11649`）。
- 未显式关闭：`Application::drop` 不调用 Browser.shutdown（只 cancel memory/mindspace workers，`lib.rs:1207-1214`）；依赖 `BrowserProcess::drop` 对进程组 `SIGKILL`（`cdp.rs:590-607`），不是优雅 flush。
- 进程崩溃/SIGKILL：Drop 不执行；本轮实测 Chrome 主进程与渲染器成为孤儿进程继续存活（`evidence/crash-orphan-observation.txt`）。

## 2. 对象 Ownership 表（专项 A 要求）

| 对象 | 当前 Owner | 生命周期 | 是否共享 | 潜在问题 | 推荐 Owner |
| --- | --- | --- | --- | --- | --- |
| `Browser` handle | `Application` 单例 `Arc`（`leveler-app/src/lib.rs:1120,1623`） | App/宿主进程；懒构造 | 同一 App 内所有 Session/Turn/Agent 共享同一 `Arc`；CLI/TUI/Server 各自进程各有一个；Desktop 经 daemon 共享 | 进程级单例，无法按 Session 独立产品/Profile/进程 | Host Authority 下的 Profile/Instance/Session 协调层（仍在 App/宿主进程内，非新服务） |
| `Live` backend + 浏览器进程 | `Browser.live: Arc<Mutex<Option<Live>>>`（`session.rs:74,479-612`） | 首次 navigate 启动；`shutdown`/drop/进程崩溃结束 | 所有 Session 共享；同一进程只允许一个 | 多 Agent 共享 cookies/storage；一进程失败全挂；显式切产品可能关闭共享进程 | `BrowserInstance`（一个 Profile 同时最多一个实例），由 Host/Browser 实例管理器持有 |
| `BrowserSessionId` | `ToolContext.session_scope()`（`tools/browser.rs:67`） | 内存值，由调用 Session scope 派生；不单独持久化 | 同一 Agent Session 的 Turn 共享；父/子 Agent 共享（子 clone 父 `tool_context`，`executor.rs:2651+2714`，`with_agent_id` 只改 `writer_scope`，`executor.rs:3690-3693`） | 子 Agent 抢父 active tab、互相 bump generation（P05b 实测） | Runtime/Agent 身份派生，`BrowserSession` 独立租约：父 `session`，子 `session:agent:<id>`；子默认不继承父 Profile 授权 |
| `BrowserCandidate` / 浏览器身份 | `leveler-browser::discover`（`discover.rs`）+ `verify.rs`；配置在 Product `GlobalConfig`（`global_config.rs:1148`） | 发现快照进程内；验证事实进程内内存缓存；Profile 持久配置引用稳定 ID | 所有 Session 共享同一发现/验证快照与 Browser 配置 | 发现/验证缓存不跨重启（有意）；候选身份与 Profile 绑定未建模 | `BrowserCandidate` 保持 capability 事实；Profile 绑定稳定 BrowserFamily/Candidate 身份，由 Host 持久配置 |
| Profile 目录 | Product `Layout::browser_profile_dir()`（`layout.rs:225`）传给 `Browser`；`CdpBackend::launch` 创建 | 持久；只有 `leveler clean` 删除已删项目的 project state 才可能清理整目录（`hygiene.rs:650-683`，需确认） | 同项目所有 Session、所有产品、父/子 Agent、跨 App 进程共享 | 无 Profile 锁；跨产品目录复用；无 ephemeral/命名 Profile；关闭时 cookie 可能未 flush（实测）；目录模式 0755（依赖父 0700） | Host Profile Authority 管理元数据与数据根；浏览器独占数据内容 |
| Tab / active tab | `Browser::Live.tabs: HashMap<TabId, TabState>` / `Live.active: HashMap<BrowserSessionId, TabId>`（`session.rs:43-56`） | Browser Live 进程内；重启丢失 | 按 `session_scope` 隔离；FullAccess `with_call_authority(true)` 跳过所有权（E09 实测可见其他 Session Tab） | `adopt_new_tabs` 把未知 target 归给点击 Session（E09 复现）；同 Session 并发/父子争用 active tab | `BrowserSession` 内页面身份；Tab owner 必须是发起动作的 BrowserSession；Popup 由 opener/发起关联归属 |
| Refs / Generation | `TabState.generation`（`session.rs:43-46`）；DOM `data-leveler-ref=<gen>e<n>`（`js/snapshot.js`） | 当前 tab 生命周期；浏览器重启后新 TabId/gen 从 0 开始 | 只有同 BrowserSession 同 tab 合法；Full 例外 | snapshot 失败先 bump 使旧 ref 失效但无明确语义（E09 复现）；同 Session 并发 snapshot/act 无 per-tab 串行 | 保留现有机制；成功后才提交 generation 或错误明确声明旧 ref 失效；每个 BrowserSession/Tab 串行化操作 |
| Browser process handle | `CdpBackend.process: BrowserProcess`（`cdp.rs:479`）/ `WebDriverBackend.driver: DriverProcess`（`webdriver.rs:66-75`） | 与 backend 同生命周期；显式 shutdown 或 Drop | 进程内单实例；WebDriver 不拥有 Safari 应用进程 | SIGTERM+200ms SIGKILL 抢在 Chrome cookie flush 前（实测丢 cookie）；SIGKILL 宿主留下孤儿；失败 launch 清理见 R1 | 保持 Browser backend 拥有进程，按 Profile 实例唯一；优雅退出等待 flush 后再强制回收；孤儿清理守卫复用现有 execution-host/进程组机制 |
| Cancellation token | 工具调用级 `CancellationToken`（`tools/browser.rs:79-85` 的 `tokio::select!`）；`Browser` 不接收 token | 单次工具调用；drop future | 每调用独立；不关浏览器、不影响其他 Session | 取消只停等待，不撤回已派发动作；结果文案「cancelled」未表达可能已发生副作用（E07/P04/E08） | Runtime/工具结果保留取消意图，Browser 动作结果按“可能已执行/结果未知”语义投影；资源释放随 BrowserSession/Instance 租约而非单次调用 |
| Runtime Session scope | `ToolContext.session_scope`（`leveler-tools/src/tool.rs:46,955`）；App `capability_activations` HashMap（`lib.rs:1176,1246-1258`） | 进程内；session row 在 SQLite 持久；Scope 字符串稳定 | 父子共享 scope；进程重启后 capability activation 丢失 | Resume 同 Session 工具不可见（E06 复现） | Runtime/App：Session 激活状态随既有 Session 持久化权威恢复；父子 Agent 明确独立身份/授权 |
| Capability 激活 | `SharedCapabilityActivation`（`agent/src/capability.rs:140`）：`session` 内存集合 + `goal` 持久集合；App 按 scope 缓存 session cell | 普通 Chat：进程内；Goal：`goal_capabilities` 表持久可恢复 | 同一 App 内同 scope Turn 共享；父子共享 Arc；进程重启清空 | Chat 恢复缺激活；父子共享激活暴露工具 | App/Agent Capability Disclosure 拥有（不放进 `leveler-browser`）；Chat 会话激活需随 Session 权威持久化或在下一请求前缀明确重建，不新增第二套状态机 |
| 外部能力（CUA/ego/MCP） | 各自宿主/进程（CUA Driver、Skill、MCP server） | 各自独立 | 不由原生 `Browser` 共享；仅在模型工具面并列 | 原生与 Skill 选择边界、Skill 输出无 EXTERNAL DATA 标记（I-23 未变） | 保持独立；原生 cap 不引入 CUA/Skill/MCP 状态；外部标记由 dispatch/宿主处理 |

## 3. 专项 A 的 15 个问题（逐项回答）

1. **一个 Browser 实例属于谁？** 每次 `Application::assemble_inner` 创建一个 `Arc<Browser>`；同一宿主进程内所有 Session、Turn、父子 Agent 共享。桌面由 daemon 进程持有；CLI 每次进程各自创建；Server Mode 一个进程/一个 home 一个实例。
2. **是进程级、App 级、项目级、Session 级还是 Agent 级？** 代码对象是 **App/进程级**；其 Profile 目录是 **项目级**（`state_dir` 按 repo hash）；Tab 所有权是 **Session 级（`session_scope`）**；不是 Agent 级（父子共享）。
3. **同一个 Browser 实例是否在多个 Agent 之间共享？** 是。同一 App 内所有 Agent Session + 父子 Agent 共享一个实例、一个浏览器进程、一个 Profile；Tab 只有 session_scope 字符串隔离；FullAccess 会跳过该隔离（E09）。
4. **当前是否只允许一个 Live Backend？** 是。`Browser.live: Arc<Mutex<Option<Live>>>`；`ensure_live` 在已有 live 且同候选/存活时复用；不同产品且无别的 Session tabs 时替换旧 backend；只有 `navigate` 可触发启动/重建。
5. **一个 Agent 是否可以同时操作多个 Browser？** 单个 App/Session 不能同时拥有多个 Live 浏览器。可通过 `browser` 参数切换产品（会关旧进程、丢旧 tabs），或另起独立 CLI 进程/不同 `LEVELER_HOME` 才可能并行；同一项目 Profile 目录下并行会撞 Chrome singleton（E05）。
6. **一个 Browser 是否可以服务多个 Agent？** 是，当前默认就是共享服务：同 App 多 Session 共享进程与 Profile，按 Tab 归属隔离页面；不同 Agent Session 的 cookies/localStorage/IndexedDB 在同一 Profile 内互通。
7. **Tab ownership 的实际边界是什么？** `Browser::Live.tabs` 把每个 `TabId` 绑定到创建它的 `BrowserSessionId`；`own_tab` 拒绝其他 Session（`TabClosed`）。`tabs()` 只返回本 Session 的 tabs；`adopt_new_tabs` 在 click 后把所有未知 page target 归给点击 Session（E09 复现误收养）；FullAccess (`with_call_authority(true)`) 跳过 owned_tab 与 owned_tabs 过滤。WebDriver/Safari 同样使用 window handle 作 TabId，无 opener 归属。
8. **Profile 是如何确定的？** 由 Product `Layout::browser_profile_dir()` 固定：`<LEVELER_HOME>/state/projects/<encoded-canonical-repo>/browser/profile`，构造时传给 `Browser`，经 `launch_backend` 传给 `CdpBackend::launch_with_metadata_block` → `--user-data-dir`。没有配置项或模型参数可改变；Safari 不使用。
9. **父 Agent 和子 Agent 是否共享 `session_scope`？** 是。`child_for_role_on` clone 父 `tool_context`（含 session_scope）；`sub_agent_run_future` 只调用 `.with_agent_id(id)`；`with_agent_id` 只设置 `writer_scope` 与 `agent_id`。同时子 executor 共享 `capabilities: self.capabilities.clone()`。P05b 真实 Provider 证明：父打开 tab-2 `/a`，explorer/默认子 Agent navigate 到 `/form` 实际把同一 tab-2 导航走，父随后看到 R3A Form。
10. **`with_agent_id` 是否改变 Browser 所有权？** 不。只改 `writer_scope`；`BrowserSessionId` 仍取 `session_scope`；`Browser` 不读 agent_id。
11. **当前 cancellation 是否能够准确作用于目标 Session？** 工具级 `cancellable!` 只对本次工具调用 future `select!`，丢弃 future；不传 token 到 Browser；不会停止已发往 CDP/浏览器侧的动作，也不会关闭浏览器/其他 Session。P04/E07 证明取消后服务端已收到副作用请求，浏览器保持 Live，其他任务继续。因此“准确作用于目标 Session”只对等待期成立，不代表动作未执行。
12. **`Browser::shutdown` 是否可能关闭其他使用者的浏览器？** 会。`shutdown` 取走整个 `Live` 并关闭唯一共享进程，影响 App 内所有 Session/Agent；调用入口是宿主整体关闭（TUI/CLI run/daemon retire/server drain），不是单 Session 关闭。无 API 可按单个 BrowserSession/BrowserInstance 关闭。
13. **App 退出和 Agent Session 退出是否真正区分？** 否。Agent Session 结束/归档/删除不触发任何 Browser Session 清理（无 BrowserSession 注册表）；只有 App/宿主退出才关闭 Browser。因此 Tab/内存/临时状态无 Session 级生命周期；Profile 数据跨 Session 持久。
14. **Browser 注册、激活和实际连接是否被混为一个状态？** 多处状态分离且有投影不一致：
    - 静态可用：`has_supported_candidate()`（App `capability_availability`）；
    - 能力激活：`CapabilityDisclosure` active（内存/Goal 持久）；
    - 发现快照/验证缓存：`Browser.discovery` + `VerificationStore`（进程内）；
    - Live 连接：`BrowserStatus::{NotStarted, Live, Disconnected}`（`status` 查询 `backend.is_live()`，R1 已修）；
    - Server `/v1/capabilities` 仍用 `resolve(None)`（product-only），与 App 的 `has_supported_candidate` 投影不一致；开放候选 `product=None` 时会误报不可用。
    - 工具暴露、激活、Live 连接是三个不同事实；模型界面将它们投影为 tools/catalog/result。
15. **是否存在资源状态重复存储或多个事实来源？** 有若干分层投影，且存在真实风险：
    - `Connection.dead`（CDP socket）与 `Live.disconnected` 分离：`status()` 已查询 `is_live()`，但 `ensure_live` 只在 navigate 重建；`Live.disconnected` 记录 first reason。
    - `WebDriverBackend.live` 与 `Live.disconnected` 分离。
    - `CdpBackend.tabs`（TabId→target/session）与 `Live.tabs`（TabId→session/generation）是两个层次投影，`sync_targets` 负责回收/发现新 target，`adopt_new_tabs` 再分配所有者；无 opener 关联。
    - 工具层 capability activation（App 内存）与验证/发现缓存、Session DB 的 goal_capabilities 分离；普通 Chat activation 不持久化。
    - 可用性事实在 App `capability_availability`、Desktop settings `view_for_browser`、Server `/v1/capabilities` 三处投影，其中 Server 仍用 product-only `resolve(None)`。
    - `BrowserStatus` 仅在 `status()` 查询时更新 disconnected 状态；`Browser` 自身不持久化。

## 4. 当前架构图

```mermaid
flowchart TB
  subgraph Runtime["Runtime / Coding Domain (process)"]
    RT["AgentSession / Turn / ChildAgent{id}<br/>session_scope, cancellation token<br/>external-content marker"]
    CAP["CapabilityDisclosure<br/>active: SharedCapabilityActivation (memory)<br/>goal: goal_capabilities (SQLite)"]
    REG["model_surface<br/>browser_tab / act / inspect"]
    RT --> CAP --> REG
  end
  subgraph App["Application process (leveler-app)"]
    APP["Application<br/>capability_activations: HashMap scope -> cell"]
    BROWSER["Arc Browser singleton<br/>live: Mutex Option Live"]
    DISC["discovery snapshot + VerificationStore (memory)"]
    TOOLS["Browser tools (leveler-tools)<br/>BrowserSessionId = session_scope<br/>with_call_authority(full_execution)"]
    APP --> BROWSER
    APP --> DISC
    CAP --> TOOLS --> BROWSER
    REG --> TOOLS
  end
  subgraph Live["Live browser (one per Application)"]
    CDP["CdpBackend<br/>process group = BrowserProcess --headless=new<br/>--user-data-dir=project-profile<br/>--use-mock-keychain<br/>Target.setAutoAttach"]
    WD["WebDriverBackend<br/>safaridriver -> Safari automation window"]
    OBS["Live.tabs: TabId -> {session, generation}<br/>Live.active: session -> TabId<br/>Observation buffers (memory)"]
    BROWSER --> CDP
    BROWSER --> WD
    BROWSER --> OBS
  end
  subgraph Disk["Product state (durable)"]
    PROF["LEVELER_HOME/state/projects/repo-hash/browser/profile<br/>(Chrome cookies/localStorage/IndexedDB; shared all sessions/products)"]
    DB["sessions.db / goal_capabilities / permissions.yaml"]
    CFG["~/.leveler/config.toml<br/>[browser].default, [[browser.custom]]"]
  end
  CDP --> PROF
  APP --> CFG
  APP --> DB
```

## 5. 已验证事实与未验证边界

已验证（真实 CFT 159.0.8154.112，隔离 HOME/LEVELER_HOME/Profile，本地 fixture）：
- 当前 App 单例/共享行为：两个 Session 同进程共享浏览器与 Profile（P01/P03、P05b）。
- 父子 Agent 共享 `BrowserSessionId` 与 active tab（P05b）。
- Profile 持久保存 localStorage/IndexedDB；cookie 在优雅关闭下持久（E01 原始/prod probe），生产 shutdown 存在竞态丢失（raw 关闭竞态对照/P07/R3A-I-01）。
- 同 Profile 第二个 Chrome 进程 exit 21；生产 `launch` 会先删除已有 `DevToolsActivePort`（E05）。
- `window.open` 弹窗在 `Target.setAutoAttach` 下导致 CDP 15s 超时（E09b 与原始对照）。
- 取消不关闭浏览器/不影响其他 Session，但副作用可能已发生（E07/E08/P04）。

未验证：
- Safari 真实运行、Safari Profile 隔离/共享、Safari Headed/Headless（本轮 NOT_TESTED；不修改用户 Safari 设置）。
- Windows/Linux 实机；macOS 之外 `Target.setAutoAttach`/Chrome 行为；真实 Chrome/Edge/Brave stable 通道（仅 CFT 159 实测）。
- Server Mode 多用户真实跨租户验证（源码确认共享；未做多 token 真实登录泄露实验；仅单示例服务任务）。
- Profile 目录 0700 保护下的跨 OS 用户攻击面（依赖父目录 0700；未做渗透验证）。
- CUA/ego/MCP 运行时行为（保持现状，未重新做专项审计）。