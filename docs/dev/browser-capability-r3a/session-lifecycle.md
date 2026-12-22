# Session 与浏览器生命周期（专项 L）

> 结论先行：当前 **Browser 进程生命周期绑定 Host 进程（以及首次 navigate 的懒启动）**，不绑定 Agent Turn 或 Agent Session；TUI/CLI headless 在进程退出时关闭，Desktop daemon 在 UI 断开后继续存活并在 30 分钟无活动后退出（浏览器随之优雅+强制关闭）；Server Mode 在整个实例存活期间保留浏览器。没有 BrowserSession 级关闭、临时 Profile 或按 Session 释放。目标设计把生命周期拆成四层：Profile（持久数据）→ BrowserInstance（进程，绑定 Profile 独占租约）→ BrowserSession（Agent 使用权）→ Tab/Ref（页面状态）。

## 1. 各入口的真实归属

| 入口 | 宿主进程/组合 | Browser 实例数 | 退出路径与证据 |
| --- | --- | --- | --- |
| `leveler run`（headless 单任务） | 单进程 `Application`（`run_cmds.rs:64`） | 1 个 `Arc<Browser>` | 任务结束或 error 后 `app.browser().shutdown().await`（`run_cmds.rs:148`）；SIGINT 取消后同样经过 |
| `leveler run --resume` | 新进程 `Application`（`run_cmds.rs:1953`） | 新 `Arc<Browser>`；Profile 目录沿用 | 结束 `shutdown`（`run_cmds.rs:2047`）；Capability 激活不恢复（E06） |
| `leveler run --parallel` | 单进程，多子 Agent | 1 个共享 Browser（若浏览器被使用） | 正常/错误均 `shutdown`（`run_cmds.rs:220,224`） |
| TUI `leveler` / `leveler resume`（in-process） | 单进程 `Application` | 1 个 | `ClientExitScope::EndsWithClient`；`finish_shutdown` 调 Browser.shutdown（`interactive.rs:2228`） |
| `leveler serve` daemon（Desktop/本地客户端连接） | 长驻进程 `Application`；Desktop 客户端 Detach | 1 个 | 无 UI 连接且 active turn/background 为 0 后 30 分钟 idle eviction（`runtime-host/src/server.rs:12-19`）；退出触发 `finish_daemon_retirement`→`finish_shutdown`（`interactive.rs:2188-2228`）；SIGTERM/SIGHUP/Ctrl-C 发送 Quit（`run_cmds.rs:1757-1795`）→ `interactive.rs:11645-11649` |
| `leveler server`（Server Mode） | 长驻进程 `ServerHost` + `Application` + `InProcessRuntimeClient`（`server/host.rs:116-160`） | 1 个共享于所有 sessions/tokens | drain/forced 路径经 `finish_daemon_retirement` 或 `ClientCommand::Quit` 进入 `finish_shutdown`；客户端断线不关闭 Browser；无 Profile 管理端点 |
| Desktop 手动 Browser 面板（`ManualBrowser`） | Electron WebContentsView（`desktop/src/browser.cjs`） | 独立于 Agent Browser | 与 Agent 浏览器无共享；关闭窗口时 `browser.destroy()`（`main.cjs:189`） |
| `leveler browser test` / Desktop 测试连接 | CLI/桥进程内独立 `Browser`，Profile 为 `<home>/cache/browser-verification-profile` | 临时探测实例 | `TempProfile::create` 0700，Drop 删除目录（`session.rs:1107-1136`）；不触碰 Live Session |
| 未来 Scheduler / 其他 Host | 由宿主进程创建独立 `Browser`/Profile 根 | 待设计 | 应与当前 `leveler-browser` API 独立；不能依赖 CodeLeveler 单例 |

## 2. 生命周期矩阵（当前实现）

| 场景 | Runtime | Browser Session | Browser 进程 | 临时 Profile | 持久 Profile | Tab / Ref |
| --- | --- | --- | --- | --- | --- | --- |
| 创建（新 Session/Turn） | App 组装 ToolContext；capability active 空 | `BrowserSessionId` 字符串第一次出现；无对象注册 | `NotStarted`；首次 navigate 才启动 | 当前无临时 Profile | `<state>/browser/profile` 在首次 CDP launch 时 `create_dir_all` | 首次 navigate 新建/认领 tab，gen=0→1 |
| 使用（同 Turn 多次调用） | 同 Turn engine/context | 同一 `session_scope` | 复用唯一 Live；所有调用串行经过 `live` 锁只在启动/校验/所有权短锁 | N/A | 浏览器读写 | Tabs/active 更新；snapshot/act 推进 gen |
| 使用（同一 Session 下一轮） | 下轮重新组装 engine，但同一 App capability 内存 cell 仍在 | 同一字符串；无重连逻辑 | 复用上一轮 Live（同一 App 进程） | N/A | 沿用 | Tabs/active 保留；P01/P03 实测跨轮同 tab |
| 暂停（Agent 等待用户/空闲） | Turn 停下；无自动 suspend | 无暂停 | 进程保留（仅宿主关闭时结束） | N/A | 沿用 | 保留 |
| Esc/取消当前任务 | `task_cancel` 触发 tool future drop；消息晋升由 Runtime 既有 `promote_pending_inputs` 处理（`interactive.rs:5635`） | 无注销；未结算的 in-flight 调用仅放弃等待 | 不关闭；可能仍在执行已派发动作（P04：cancel 后服务端仍记录 mutation） | N/A | 沿用 | 保留；已发起的页面副作用可能已发生 |
| Turn 完成 | Tool results 结算；外部标记 | 保留 | 保留 | N/A | 沿用 | 保留 |
| Agent 完成 / Agent Session 归档/删除 | Session 行更新；**不触发 Browser 清理** | 无结算/无租约释放 | 不关闭 | 当前无 | 保留 | 保留（内存泄漏直到宿主退出或显式关闭） |
| 新消息继续 | 新 engine（同 App 进程内重新 compose）；capability active 可能仍在 | 同 scope | 同 Live 复用 | N/A | 沿用 | 同 tabs/active 可继续（P01/P03） |
| 会话切换（TUI/Desktop 同 daemon） | 客户端切 session；宿主 App 不变 | 各自 scope | 共享同一 Browser；其他 Session 的 tabs 仍在内存 | N/A | 共享同一 Profile | 当前 Session 的 tabs 按所有权可见 |
| UI 关闭（Desktop/TUI detach） | 客户端断开；daemon 保留 | 保留 | daemon 存活期间保留；30 分钟无 turn/后台任务/UI 后 daemon idle 退出→Browser shutdown | N/A | 持久化 | 保留至 Browser 关闭；daemon 退出后丢失 |
| Host 正常退出 | `finish_shutdown` / run 结束 | 无逐 Session 清理 | `Browser::shutdown`→CDP `Browser.close` + `BrowserProcess::reap`（SIGTERM + 200ms + SIGKILL） | 无临时 | 目录保留；但 cookie flush 可能丢（R3A-I-01） | 丢失 |
| Host SIGKILL / 崩溃 | 进程立即消失；无 cleanup | 丢失 | 进程组孤儿继续存活（`crash-orphan-observation.txt`），持有 Profile 锁 | N/A | 目录保留；下次启动可能遇 SingletonLock | 内存丢失，孤儿浏览器页面仍存活但无连接 |
| 服务端断线（Server Mode SSE/客户端断开） | Turn 可继续（现有 Runtime 行为） | 保留 | Server 进程保留 | N/A | 沿用 | 保留 |
| Server 实例关闭/drain | `finish_daemon_retirement`/Quit→finish_shutdown | 无逐 Session 清理 | `Browser.shutdown` | N/A | 沿用 | 丢失 |
| Browser 异常退出/被用户关闭 | 下一次操作可能返回 Disconnected；`status()` 反映 Disconnected（R1） | 无自动恢复对象 | 进程消失；下一次 `navigate` 在 `ensure_live` 替换并新建（丢弃旧 tabs） | N/A | 保留（若优雅/被外部关闭） | 旧 TabId/Gen 丢失；P06 中模型重试 navigate 成功打开新实例 |
| 进程崩溃后重启（新 Host 进程） | 新 `Application`；SQLite session 恢复 | `BrowserSessionId` 仅字符串；capability active 丢失（普通 Chat） | `NotStarted`；首次 navigate 新进程 | N/A | 目录仍在；chrome cookie 可能因上次异常退出未写 | 全部丢失，需重新打开页面 |
| 用户主动关闭浏览器窗口（Headed/CDP） | WebSocket 断开；`Live.disconnected` 记录 | 旧 refs 全部失效（Disconnected） | 进程结束 | 场景未实现（当前无 headed） | 保留 | 丢失 |
| 用户主动删除 Profile | 当前无 Profile 概念/无 UI；只能手删目录或 `leveler clean` 删已删项目 state | 若 live 仍持有目录，删除运行中的 Chrome 文件可能失败/损坏未验证 | 未验证 | N/A | 被外部删除 | 下次启动新建空目录 |
| 用户手动修改 `[browser].default` | `set_configuration` 热应用；live 不变（R2） | 保留 | 新调用才按新配置；同进程 live 选择优先 | N/A | 沿用 | 保留 |
| 切换 browser 产品（同 Session navigate） | Tool input `browser` | 同 scope | 若其他 Session 有 live tabs→`Conflict`；否则关闭旧 live，启动目标候选，旧 tabs 丢失 | N/A | 同一目录被不同产品共用（未验证兼容） | 旧 refs/tab 失效；新进程 tab 从 0/1 起 |

## 3. 生命周期应该绑定到谁（结论）

| 对象 | 当前依赖 | 推荐依赖 | 原因 |
| --- | --- | --- | --- |
| Browser 能力安装/发现 | Host 进程 + 设备 OS | Host 进程 + OS 实时/缓存（可重新发现） | 安装与配置是宿主事实；不持久化“已验证”结果（R2 约束） |
| BrowserInstance（进程/连接） | Host 进程 + 懒启动 | **Profile 数据目录独占租约**；由 BrowserSession 持有引用；最后一个租约释放时结束 | 同一 Profile 不能两个进程同时写；进程属于当前占用它的会话，不应被 UI 窗口或 Agent Turn 直接决定 |
| 持久 Profile 数据 | Host 文件系统 | 独立于 Session/Turn/UI/进程，直到用户显式删除数据（或 `leveler clean` 确认清理已删项目整 state） | 登录态必须跨 Agent Session、重启、UI 关闭持续 |
| 临时 Profile 数据 | 当前不存在 | **BrowserSession（或显式子作用域）**；宿主退出时清理所有已拥有的临时目录；崩溃后下次启动按所有权标记清理 | 任务/会话隔离；不能永久残留；不能因为一次 Turn 完成或单次取消就丢仍需续用的状态 |
| BrowserSession（tabs/refs/obs/lease） | 无对象，由 session_scope 隐式表达 | **AgentSession（主）与 ChildAgent（子作用域）**；子默认不继承父持久 Profile 租约 | 同 Session 跨 Turn 保留页面；子 Agent 不能抢父 tab |
| Tab / Ref / Generation | BrowserInstance 生命周期 | BrowserSession 生命周期；实例关闭或 Tab 关闭/导航/新成功的 snapshot/失败语义均结算 | 现有 per-tab generation 机制保留，补所有权/失败语义 |
| UI 窗口 | Desktop 断开不关闭 daemon；TUI 进程内 UI 退出即关闭 | 不直接决定 BrowserInstance；UI 只是观察者/控制入口；Desktop 退出后 daemon 是否继续由显式宿主策略（空闲超时）决定 | 满足“Desktop 重新打开不无故销毁有效 Browser Session”，同时不新增常驻服务 |
| Server 客户端连接 | 断线不关闭进程 | 不直接决定 BrowserInstance；Server 宿主生命周期决定全部实例；多用户隔离留待 Profile 授权层 | 保持现有 Runtime 断线语义，不因 Browser 引入第二套队列 |

## 4. 现有机制复用与未实现点

- 复用现有：Runtime session 取消/晋升（`interactive.rs:5635`）、进程组/JobObject 回收（`cdp.rs:479-607`）、OS flock（`leveler-engine-core/src/runtime_boot.rs:39-55`、`leveler-execution/src/execution_host.rs:502-540`）、`TempProfile` 0700 + Drop 清理（`session.rs:1107-1136`）、daemon idle eviction（`interactive.rs:2171+`）、`EnvSnapshot` 最小环境（`process.rs`）。
- 尚未存在：BrowserSession 注册/租约、BrowserInstance 多实例管理器、Profile 配置/元数据/锁、headed 启动、ephemeral Profile 清理、Session 关闭 hook、孤儿 Browser 清理守卫（当前仅宿主 SIGKILL 后人工清理）。均归 R3-B/C/D，不新建常驻 Browser 服务或第二套调度器。