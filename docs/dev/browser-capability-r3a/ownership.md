# Ownership、身份关系与推荐 Owner

## 1. 身份关系（概念模型，不要求九种独立结构）

```mermaid
flowchart LR
  S["AgentSession<br/>(session_id, session_scope)"]
  A["Agent / ChildAgent<br/>(parent session; child agent_id)"]
  BS["BrowserSession<br/>(usage lease; tabs/refs/observations)"]
  BI["BrowserInstance<br/>(one real browser process; profile lock)"]
  BP["BrowserProfile<br/>(stable id, display name, kind, browser binding)"]
  BC["BrowserCandidate<br/>(discovered executable + verified protocol/capabilities)"]
  T["Tab<br/>(backend target identity)"]
  R["Ref<br/>generation-token e n"]
  G["Generation<br/>(per-tab snapshot epoch)"]

  S --> A
  A --> BS
  BS --> T
  T --> R
  T --> G
  BP --> BI
  BS -. "lease on exclusive profile" .-> BI
  BC -. "launch backend executable" .-> BI
  BI --> T
  S -. "current source uses session_scope as BrowserSessionId" .-> BS
```

| 关系问题 | 当前实现 | 推荐目标 |
| --- | --- | --- |
| 谁拥有谁？ | App 拥有唯一 `Browser`；`Live` 拥有唯一 `backend`；`Live.tabs` 把 Tab 绑定到 `session_scope`；Profile 目录由 Project Layout 拥有 | Host 拥有 Profile 配置与数据根；`BrowserInstance` 独占一个 Profile 数据目录；`BrowserSession` 持有实例使用权；Tab/Ref/Generation 属于 BrowserSession |
| 谁可以复用谁？ | 所有 Session/Agent 复用同 `Browser`/同进程/同 Profile；同进程靠 Tab 所有权区分 | 同 BrowserSession 可复用自身 Tab；同实例可服务显式授权共享（默认子 Agent 不复用父持久 Profile 授权）；不同 Profile/Ephemeral 不互相复用 |
| 谁负责关闭？ | 宿主进程整体退出关闭唯一进程；无单 Session 关闭；cancel 不关闭 | `BrowserSession::close` 释放租约；最后一个租约结束时实例可关闭（ephemeral 进程 + 清理目录；persistent 优雅关闭并保留目录）；Host 退出关闭全部实例 |
| 谁负责取消？ | Tool 层 `select!` drop future；Browser 不感知取消；不清理任何资源 | Runtime 取消只结束本次调用等待；BrowserSession/Instance 结算由租约关闭触发；动作结果保留未知语义 |
| 谁负责数据持久化？ | Chrome 自身写 `<project>/browser/profile`；Leveler 不写 Profile 元数据 | 浏览器拥有 cookies/localStorage/IndexedDB；Leveler 只持久 Profile 配置/稳定 ID/数据目录归属元数据（不复制 cookie/token/密码） |
| 谁负责真实资源回收？ | `BrowserProcess`/`DriverProcess`（reap/Drop）；Host 在退出入口调用 `Browser::shutdown` | Host/Browser Instance 负责进程树回收、优雅 flush 等待、profile 锁释放；Host 负责孤儿清理（复用现有进程守卫模式） |
| 哪些身份可以跨进程？ | `session_id`（SQLite）、Profile 目录路径（文件系统）；`BrowserSessionId` 是字符串 scope 可复用但进程内无对象 | Session ID、Profile ID、Profile 配置、浏览器候选 ID（可重发现）；`BrowserInstance` 进程 PID/Connection 不可跨进程 |
| 哪些只能在当前运行期有效？ | `Live`、TabId（`tab-N`）、Generation、Ref、Observation、`disconnected` reason、验证缓存、CapabilityDisclosure active | BrowserInstance handle、TabId、Generation、Ref、Observation、连接状态、实例锁（OS flock 生命周期） |

## 2. 各身份权威源与推荐 Owner

| 事实 | 当前权威 Owner | 生产位置 | 推荐 Owner（R3 目标） |
| --- | --- | --- | --- |
| Browser 产品/候选发现、身份与信任 | `leveler-browser`（`discover.rs`/`platform.rs`/`verify.rs`） | `capabilities/leveler-browser/src/discover.rs`、`verify.rs` | 保持 `leveler-browser`；不引入产品语义 |
| 默认产品选择与手动浏览器配置 | Product `leveler-app` + `GlobalConfig` | `global_config.rs:1148-1225`、`browser_config.rs` | 保持 Product；新增 Profile 配置也留在 Product Host 配置层 |
| 项目 Profile 目录分配 | Product `Layout::browser_profile_dir()` | `domains/coding/leveler-project/src/layout.rs:225` | Host Profile Authority：固定 roots（持久/临时/旧兼容），由 Host 分配并校验权限 |
| 静态候选可用性 / 工具注册 | App `capability_availability` (`leveler-app/src/lib.rs:2852`) + `CapabilityPacks` | `lib.rs:2863-2898`、`leveler-tools/src/registry.rs:741-747` | 保持 App/Coding Harness；Server `/v1/capabilities` 改复用同一事实 API（`has_supported_candidate || live`），不新增投影权威 |
| 能力激活 / 工具暴露 | Agent `CapabilityDisclosure` + App `capability_activations` | `agent/src/capability.rs`、`app/src/lib.rs:1246-1258` | 保持 Agent/App；普通 Chat Session 激活持久化由 Session 权威扩展，Profile 不承担此职责 |
| 权限/审批/NetworkScope/Full | Coding ToolHost + `leveler-execution` | `leveler-tools/src/tool.rs`、`leveler-execution/src/policy.rs` | 保持唯一权威；Browser/Profile 不新增权限系统；Profile 管理 UI 动作走 Host/产品授权（不是模型工具） |
| BrowserSession（Tab/Ref/Generation/观测） | `leveler-browser::Browser::Live` | `capabilities/leveler-browser/src/session.rs` | `leveler-browser` 内 BrowserSession/Instance 状态；由 Host 组合与生命周期调用驱动 |
| Browser 进程与驱动 | `CdpBackend`/`WebDriverBackend` | `cdp.rs:479-607,1477-1485`、`webdriver.rs:66-75,231` | `leveler-browser` 实例管理，Host 提供退出/孤儿清理合同 |
| Profile 内部登录数据 | 浏览器自身 | `<profile>/Default/...`（cookies/localStorage/IndexedDB） | 浏览器自身；Leveler 只管理目录归属/配置，绝不解析或复制内容、不写 logged_in |
| 外部 CUA/ego/MCP 会话 | 各自宿主 | `capabilities/leveler-cua`、`products/leveler-computer-use`、外部 Skill/MCP | 保持独立，不并入 Browser 状态机 |

## 3. 真实调用关系中的所有权缺陷

1. `with_agent_id` 只设置 `writer_scope` 与 executor `agent_id`（`executor.rs:3690-3693`），而 `BrowserTabTool` 的 `scope()` 直接读取 `ToolContext.session_scope()`（`tools/browser.rs:67-69`）；子 executor clone 父 `tool_context`（`executor.rs:2651-2720`），所以父子共用 `BrowserSessionId` 与 `Live.active`，P05b 已真实复现。
2. `Live.active` 以 `BrowserSessionId` 为 key，父子/并发调用更新同一个 active tab；`snapshot`/`act` 在 `BrowserSessionId` 级别写入 active，没有 per-agent 隔离。
3. `Live.tabs` 的所有者只在 `open_tab`（new_tab/首次 navigate）时赋值；`adopt_new_tabs` 对任何未知 target 无条件归属点击者（`session.rs:1082-1102`）。`CdpBackend::sync_targets`（`cdp.rs:847-877`）不读取 `targetInfo.openerId` 或 `windowOpen` 事件，因此没有真实 opener 事实可用于归属。
4. `Browser` 没有按 Session 的关闭/租约接口：`shutdown()`（`session.rs:430-436`）直接关闭唯一 live；没有 `close_session`/`detach`。取消路径只 drop future，不会移除 Session 的 tabs/active；若希望释放临时浏览器，当前没有对应机制。
5. Profile 锁缺失：Profile 目录由 `CdpBackend::launch_with_metadata_block`（`cdp.rs:661-674`）直接 `create_dir_all` 并删除 `DevToolsActivePort`；没有 Host 级 flock/租约；E05 证明第二个进程会在 420ms 内以 Chrome exit 21 失败，并且第二个 launch 会先删除第一个实例的活跃端口文件。

## 4. 推荐 Owner 边界（不新增第二套 Runtime/服务）

- **`leveler-browser` capability**：拥有 BrowserCandidate（已有）、BrowserInstance 抽象（真实进程/协议/能力/观测）、BrowserSession（Tabs/Refs/Generations/观测）与 Profile 数据目录的使用协议；不读产品配置、不管理 UI、不决定权限。
- **Product Host（CodeLeveler 或未来 MuxLayer）**：拥有 Profile 配置与稳定 ID 的持久存储、数据根目录、用户 UI/审批、Profile 生命周期编排（创建/打开/关闭/移除/删除数据）、浏览器进程实例注册表的宿主生命周期（在进程内协调，不建独立常驻服务）、EnvSnapshot/进程清理/孤儿守卫。
- **Runtime/Agent**：拥有 Agent Session ID、父子 Agent 身份、取消 token、能力激活、外部内容标记、执行结果与恢复；`BrowserSession` 身份由 Agent 身份派生但不复用父子 scope。
- **CUA/ego/MCP**：保持独立边界，不进入上述状态机。