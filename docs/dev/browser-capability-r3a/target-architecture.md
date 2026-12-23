# 推荐目标架构设计

> 一句话：**Profile 管数据身份（Host Authority），BrowserInstance 管独占的真实进程与协议连接（`leveler-browser`），BrowserSession 管一个 Agent 会话的使用权与页面身份（Tab/Ref/Generation），Tab 管页面。** 默认零配置为每个 Agent Session 自动创建临时 Profile + 独立 Instance；持久 Profile 由用户显式创建/授权，同一 Profile 同时一个 Instance；模式（Headless/Headed）是启动维度且切换需显式重启；取消/恢复不新增第二套 Runtime/权限/队列/服务。所有新增能力在现有 `leveler-browser`、`leveler-app`、`leveler-tools`、Storage 权威上演进。

## 1. 身份关系（概念映射，不要求九种独立结构）

```mermaid
flowchart TB
  subgraph AgentDomain["Runtime + Coding Agent Domain"]
    AS["AgentSession<br/>session_id / session_scope"]
    AG["Agent / ChildAgent<br/>agent_id; child scope = parent:agent:id"]
    CAP["CapabilityDisclosure<br/>persisted session activation + per-turn availability/permission"]
  end
  subgraph Host["Product Host (CodeLeveler / future MuxLayer Host)"]
    AUTHORITY["Profile Authority<br/>profiles.toml + fixed roots<br/>授权环境列表 per session"]
    LEASE["Instance/Session coordinator<br/>(process-local + OS flock)"]
  end
  subgraph Capability["leveler-browser"]
    BS["BrowserSession<br/>BrowserSessionId, tabs ownership, refs/gen, observations"]
    BI["BrowserInstance<br/>one process/backend, exclusive profile lock"]
    BC["BrowserCandidate + capabilities"]
    TAB["Tab<br/>backend target / window handle"]
    REF["Ref generation-token e n + Generation epoch"]
  end
  subgraph BrowserDisk["Browser-owned data"]
    PD["Profile data dir<br/>cookies / localStorage / IndexedDB<br/>(never parsed by Leveler)"]
  end
  AS --> AG
  AS --> CAP
  AG --> BS
  AUTHORITY --> BS
  AUTHORITY --> BI
  LEASE --> BI
  BS -- "exclusive profile lease" --> BI
  BC --> BI
  BI --> TAB
  BS --> TAB
  TAB --> REF
  BI --> PD
```

| 身份 | 谁拥有/创建 | 生命周期 | 可跨进程？ | 谁关闭/回收/取消 |
| --- | --- | --- | --- | --- |
| AgentSession | Runtime/Storage | 持久（sessions.db） | 是（id 持久） | Runtime 既有生命周期 |
| Agent / ChildAgent | Agent executor/子 Agent 运行时 | 任务/子任务 | 运行期；durable child spec 例外 | 父/取消 token/子结算 |
| BrowserSession | `leveler-browser` 实例协调层，由 AgentSession/宿主请求创建 | 会话使用租约（同 Session 跨 Turn 保留；子独立） | 否（运行期对象；ID 由会话身份派生） | 租约释放/会话结束/Host 退出；取消只结束单调用 |
| BrowserInstance | `leveler-browser`（Host 发起启动） | 一个 Profile 的一个真实进程/协议连接；懒启动 | 否（PID/连接仅进程内；Profile 数据跨进程） | 最后租约释放/显式关闭/Host 退出/崩溃回收；优雅 flush 后才强杀 |
| BrowserProfile | Host Authority（配置/元数据/数据根）；浏览器拥有内容 | 持久（直到用户显式删除数据）；临时为 Session 生命周期 | 配置/ID 可跨进程；数据目录跨进程 | 用户删除数据/临时清理；Host 管理锁与数据根 |
| BrowserCandidate | `leveler-browser` discovery + 验证；Product 配置引用 | 发现进程内快照；身份指纹失效重验 | 配置可跨进程；验证事实不持久 | 重新发现/验证；不拥有进程 |
| Tab | BrowserInstance/backend；owner BrowserSession | Instance 内页面；关闭/崩溃丢失 | 否 | BrowserSession close_tab、实例结束、崩溃 |
| Ref / Generation | BrowserSession/Tab 内存；DOM attr 展示 | 旧 snapshot 被新成功 snapshot/导航/实例 epoch 取代即失效 | 否 | 新 snapshot 提交/导航/关闭/实例结束 |
| 外部 CUA/ego/MCP Session | 各自宿主 | 各自 | 各自 | 各自 |

## 2. 目标架构图（当前→目标映射）

```mermaid
flowchart TB
  subgraph Runtime["Generic Runtime / Agent (existing)"]
    RT["Session/Turn/Task, cancellation token<br/>External content marker, recovery facts"]
    CAP["CapabilityDisclosure<br/>session activation durable (Chat fixed)<br/>availability/permission recomputed each turn"]
    TOOLS["Coding browser_tab/act/inspect (thin)<br/>environment token, outcome semantics"]
  end
  subgraph App["Application / Host Composition (existing, evolved)"]
    CFG["GlobalConfig [browser].default/custom<br/>+ BrowserProfileStore profiles.toml (new separate file)"]
    AUTH["Host Profile Authority<br/>roots, 0700, ownership markers, authorization<br/>legacy dir preserved"]
    COORD["Browser Manager (process-local)<br/>BrowserInstance map + Profile flock<br/>(no new daemon/service)"]
    AVAIL["capability_availability<br/>has_supported_candidate || live<br/>Server /v1/capabilities reuses same fact"]
  end
  subgraph Browser["capabilities/leveler-browser (existing, evolved)"]
    DISC["Discovery/Identity/Verification<br/>(unchanged R2 core)"]
    SESSM["BrowserSession / BrowserInstance<br/>ownership, tabs/popups opener, refs/epoch<br/>observations, cancellation outcome hooks"]
    CDP["CdpBackend<br/>profile dir, mode headless/headed, safe arg policy<br/>graceful shutdown wait + process group reap"]
    WD["WebDriverBackend<br/>expected Safari limits: headless unsupported, profile unsupported"]
  end
  subgraph External["External (unchanged)"]
    CUA["CUA Driver / leveler-computer-use"]
    SK["Skills (ego) / MCP servers"]
  end
  subgraph Storage["Durable facts (existing + new profile store)"]
    DB["sessions.db (session activation, grants, goals)"]
    PCFG["browser/profiles.toml"]
    PDATA["browser/profiles/profile-id/ (browser-owned data)"]
    LEGACY["legacy state/projects/repo-hash/browser/profile (unchanged)"]
    EPHEM["state/projects/repo-hash/browser/ephemeral/session-token/ (owned temp)"]
  end
  RT --> CAP --> TOOLS --> SESSM
  CFG --> AUTH
  AUTH --> PCFG
  AUTH --> COORD
  SESSM --> COORD
  COORD --> CDP
  COORD --> WD
  CDP --> PDATA
  CDP --> EPHEM
  DISC --> AVAIL
  AUTH -. "explicit adopt only" .-> LEGACY
  CAP --> DB
  External -.->|independent| RT
```

## 3. 图 3：Browser Session 生命周期

```mermaid
stateDiagram-v2
  [*] --> Requested: AgentSession/ChildAgent asks to use browser
  Requested --> Assigned: Host assigns default ephemeral profile<br/>or authorized persistent profile
  Requested --> ProfileBusy: persistent profile leased by another session/process
  ProfileBusy --> [*]: structured error; no auto queue/copy/kill
  Assigned --> InstanceStarting: no reusable instance / mode change
  Assigned --> ReusingInstance: same BrowserSession already holds instance
  InstanceStarting --> Live: launch + protocol verify/capabilities
  InstanceStarting --> LaunchFailed: preserved profile data; release lock
  LaunchFailed --> [*]
  Live --> Active: navigate/snapshot/act/inspect
  Active --> Live: tool call completes (turn continues)
  Live --> Disconnected: window closed / protocol drop / browser exit
  Disconnected --> [*]: tabs/refs epoch invalid; outcome unknown for in-flight effects
  Active --> CancelledCall: tool cancellation (only call wait)
  CancelledCall --> Active: browser/session stays live; effect may be unknown
  Live --> Closing: session end / host shutdown / idle policy
  Closing --> Closed: graceful flush wait, then release lock
  Closed --> [*]
```

## 4. 图 4：Profile 生命周期

```mermaid
stateDiagram-v2
  [*] --> Configured: user creates persistent profile (settings/CLI)
  [*] --> EphemeralCreated: Host creates ephemeral profile for BrowserSession
  Configured --> Validated: binding matches candidate family/version guard
  Validated --> LockedOpen: host acquires exclusive flock + launches instance
  EphemeralCreated --> LockedOpen: same launch path (temporary root)
  LockedOpen --> Opened: browser process running (headless or headed)
  Opened --> LockedOpen: user closes window / mode restart (graceful flush)
  Opened --> Busy: another session asks same profile
  Busy --> Opened: first owner releases or user chooses other environment
  LockedOpen --> Configured: last lease released (persistent data preserved)
  LockedOpen --> EphemeralReleased: BrowserSession ends / cancellation cleanup
  EphemeralReleased --> [*]: owned temp dir removed
  Configured --> ConfigRemoved: user removes configuration; data kept
  ConfigRemoved --> Configured: re-add / adopt existing (future)
  ConfigRemoved --> DeletionRequested: explicit Delete Data action
  DeletionRequested --> Deleted: confirm + not in use + ownership marker check
  Deleted --> [*]
  ConfigRemoved --> [*]: data directory remains on disk (no auto delete)
```

## 5. 图 5：Browser Process 所有权

```mermaid
flowchart LR
  H["Host process<br/>(Application / future Host)"] --> M["Browser Manager (in-process)<br/>Instance registry + Profile flocks"]
  M --> I1["BrowserInstance P1<br/>profile lock P1<br/>BrowserProcess pgid/JobObject"]
  M --> I2["BrowserInstance P2<br/>profile lock P2"]
  I1 --> C1["Chrome/Edge/Chromium child<br/>owner: BrowserProcess"]
  I2 --> W2["safaridriver child<br/>Safari app NOT owned by Leveler"]
  C1 --> D1["Profile data dir P1<br/>owned/managed by Host root"]
  W2 --> S["Safari automation window<br/>(no Leveler profile)"]
  H -. "graceful shutdown all owned instances<br/>wait flush -> forced reap" .-> M
  ORPH["Orphan guard (Host/platform)<br/>existing process-group guard pattern"] -. "host crash cleanup (R3-D)" .-> C1
```

## 6. 图 6：多 Agent 并发关系

```mermaid
flowchart TB
  P["Parent AgentSession S"]
  C1["ChildAgent S:agent:c1"]
  C2["ChildAgent S:agent:c2"]
  B1["BrowserSession (parent)"]
  B2["BrowserSession (child c1)"]
  B3["BrowserSession (child c2)"]
  E1["Ephemeral Profile A + Instance A<br/>(owned by parent)"]
  E2["Ephemeral Profile B + Instance B<br/>(owned by c1)"]
  E3["Ephemeral Profile C + Instance C<br/>(owned by c2)"]
  P --> B1 --> E1
  C1 --> B2 --> E2
  C2 --> B3 --> E3
  PERS["Authorized Persistent Profile P (exclusive lease)"]
  P -.-> B1
  B1 -.->|"only after Host grant; exclusive" | PERS
  X["Other session requesting P while leased"] --> BUSY["ProfileBusy error (no auto share/copy/restart)"]
  BUSY -.-> |"never touches"| PERS
```

## 7. 图 7：同一 Profile 占用冲突流程

```mermaid
sequenceDiagram
  participant SA as BrowserSession A - lease owner
  participant HA as Host Profile Authority
  participant SB as BrowserSession B
  participant L as profile.lock (OS flock)
  participant I as BrowserInstance P
  SA->>HA: use persistent profile P
  HA->>L: acquire exclusive flock (before touching profile files)
  L-->>HA: acquired
  HA->>I: launch instance / reuse existing
  I-->>HA: Live
  SB->>HA: use persistent profile P
  HA->>L: try_lock_exclusive
  L-->>HA: busy (holder metadata)
  HA-->>SB: ProfileBusy {no path, owner label, retryable after release}
  Note over SB,HA: no queue, no copy, no lock deletion, no port-file delete, no Chrome lock delete
  SA->>HA: release lease / close
  HA->>I: graceful flush wait -> close/reap
  HA->>L: release flock
  SB->>HA: explicit retry
  HA->>I: launch new instance
```

## 8. 图 8：Session Resume 流程

```mermaid
sequenceDiagram
  participant U as User / CLI / Desktop
  participant APP as Application - new process or same daemon
  participant DB as sessions.db authority
  participant CD as CapabilityDisclosure
  participant BM as Browser Manager
  participant P as Profile / Instance - new
  U->>APP: resume session S + instruction
  APP->>DB: load session + persisted capability activations + goal rows
  APP->>CD: for_session(available, permitted, persisted activation)
  Note over CD: revalidate availability/permission for this turn
  CD-->>APP: browser tools exposed if still available/permitted
  APP->>BM: resolve session's browser environment (default ephemeral or authorized persistent)
  BM-->>APP: no old BrowserSession; create new BrowserInstance on first navigate
  APP-->>U: resume notice: browser pages closed; profile data preserved; no old refs
  Note over BM: never auto-replay interrupted/unknown actions
```

## 9. 图 9：Browser 异常退出恢复流程

```mermaid
flowchart TB
  EV["Protocol call/event or status check"] --> DET{"backend is_live?<br/>websocket dead?"}
  DET -- "yes" --> OK["Live"]
  DET -- "no" --> LOST["Mark BrowserInstance Lost / Disconnected<br/>reason typed"]
  LOST --> SETTLE["For every BrowserSession on instance:<br/>- bump epoch (all old refs/tabs invalid)<br/>- in-flight effectful calls -> outcome unknown<br/>- no auto retry/replay"]
  SETTLE --> CLEAN["Cleanup owned process if alive:<br/>graceful close wait -> force reap<br/>release profile lease"]
  CLEAN --> LOCK{"profile still locked by orphan Chrome?"}
  LOCK -- "yes" --> BUSY["ProfileBusy / OrphanDetected<br/>user guidance; never delete Chrome lock/data"]
  LOCK -- "no" --> IDLE["Profile available; pages gone; data preserved"]
  IDLE --> NEXT["Next explicit navigate/use:<br/>create new instance + BrowserSession<br/>new tabs/refs from new epoch"]
```

## 10. 图 10：用户手动登录与后续复用流程

```mermaid
sequenceDiagram
  participant U as User
  participant UI as Desktop/CLI profile UI
  participant H as Host Profile Authority
  participant B as Headed Browser (isolated)
  participant S as Target Website
  U->>UI: Open profile Personal (Headed)
  UI->>H: request headed open (authorize, acquire flock)
  H->>B: launch with user-data-dir = Personal data dir (no headless)
  U->>B: navigate/login/MFA in real browser
  B->>S: user-driven authentication (Leveler never sees credentials)
  U->>B: close window
  B-->>H: process exits (graceful flush wait)
  H-->>UI: status Idle; data preserved; no logged_in flag
  Note over H: later Agent task (Headless or Headed) reuses same profile data
  H->>B: launch instance (mode per authorization) when session requests Personal
  B->>S: page requests; if website expired/requires MFA -> real page result "needs sign-in"
  Note over UI: show needs user action; never fake logged_in
```

## 11. 图 11：临时 Profile 清理流程

```mermaid
flowchart TB
  A["AgentSession / BrowserSession starts<br/>no explicit profile"] --> B["Host creates ephemeral dir<br/>state/browser/ephemeral/session-token/<br/>0700 + owner marker + profile.lock"]
  B --> C["BrowserInstance + BrowserSession use it<br/>(tabs/refs in memory)"]
  C --> D{"Session ends / child ends /<br/>host shutdown"}
  D --> E["Release lease; graceful browser close<br/>(wait flush bounded; then force reap)"]
  E --> F["Only if owned dir has matching marker<br/>and no active lock:<br/>remove ephemeral dir"]
  C --> G["Host crash / SIGKILL"]
  G --> H["Next host startup:<br/>scan ephemeral root; acquire lock;<br/>remove only marked stale ephemeral dirs"]
  H --> I["Never touch persistent profiles,<br/>legacy dir, unknown directories, symlinks"]
  D --> J["Cancellation of a single tool call<br/>-> does NOT delete ephemeral profile"]
```

## 12. 图 12：持久化 Profile 删除流程

```mermaid
sequenceDiagram
  participant U as User (Settings/CLI)
  participant UI as Confirmation UI
  participant H as Host Profile Authority / Manager
  participant L as profile.lock
  participant FS as Owned data dir
  U->>UI: Remove config OR Delete data
  UI->>H: remove_config(id)
  H-->>UI: config removed; data preserved (report)
  U->>UI: Delete data (danger action)
  UI->>U: second confirmation shows size/irreversible; disable if busy
  U->>H: delete_data(id, confirm)
  H->>L: try exclusive flock (must succeed)
  alt leased / browser open
    H-->>U: ProfileBusy; nothing deleted
  else lock acquired
    H->>H: validate id regex, canonical root, real dir not symlink,<br/>owner marker match, not legacy shared profile path
    H->>FS: delete only managed files (no symlink following)
    H-->>U: deleted report; profile config may remain empty or removed per choice
  end
```

## 13. 目标实现 Owner 与改动落点

| 能力 | Owner / 文件（拟改） | 说明 |
| --- | --- | --- |
| 会话激活持久化（R3-B0） | `leveler-app`/`leveler-agent` `CapabilityDisclosure` + Storage session authority | 复用现有 Session 持久化；不改 `leveler-browser` |
| 优雅关闭等待 flush（R3-B0/C） | `capabilities/leveler-browser/src/cdp.rs` (`BrowserProcess::reap`/shutdown)、`webdriver.rs` | 等待进程退出上限后再 SIGTERM/SIGKILL；失败路径仍回收 |
| 弹窗 autoAttach / opener 归属（R3-B0） | `cdp.rs`（setAutoAttach/events/adopt）、`session.rs` | 修复 window.open；只归属 opener 产生的 target；未归属保留 |
| Snapshot generation / epoch、观测清理（R3-B0/B） | `session.rs`、`js/snapshot.js`、`cdp.rs` | 成功后提交 generation；失败不清旧；实例/会话 epoch |
| BrowserInstance/BrowserSession 多实例（R3-B） | `leveler-browser::session`（扩展） + `leveler-app` 组合 | 不新 crate；Host 进程内协调 + OS flock；默认每 Session ephemeral |
| 取消/未知结果语义（R3-B0/D） | `leveler-tools/src/tools/browser.rs` + `BrowserSession` 派发阶段 | 复用 ToolOutput，不建事务系统 |
| Profile 配置/元数据/锁/权限（R3-C） | `leveler-app` Profile store（新 config 文件 edit）、`Layout`/Host 根、`leveler-browser` 启动选项 | 独立 `browser/profiles.toml`，不破坏旧 `GlobalConfig` |
| Headed/Headless 模式（R3-C） | `leveler-browser` LaunchOptions/CDP args + capability facts门控、Host/UI | Safari headless Unsupported；无桌面明确错误 |
| Desktop/CLI Profile 入口（R3-C） | `desktop_browser.rs`/`browser_cmd.rs`/`renderer.mjs`+`main.cjs` | 复用现有 Agent browser 设置页；不新增导航 |
| 模型环境选择（R3-C） | `leveler-tools/src/tools/browser.rs` optional environment token + Host 授权列表 | 保留三工具，无 management tool |
| Server 投影/隔离（R3-B0/D） | `leveler-server/src/http/mod.rs` + Server Host 单租户约束/后续 per-tenant | 修 capabilities；不新增远程 Profile 管理 |
| 孤儿与恢复（R3-D） | Host/平台进程守卫 + `leveler-browser` Lost/epoch + Runtime 既有恢复 | 复用现有进程组/恢复事实；不自动重放 |
| MuxLayer 复用（未来） | 保持 `leveler-browser` 产品无关 API | 不在 R3 建 MuxLayer/新 crate/公共发布 |

## 14. 本轮未实现的图示抽象边界

图中的 Profile Authority、Browser Manager、BrowserSession、BrowserInstance 都是职责/接口概念，**不需要新 crate、新守护进程或第二套 Runtime**；多数可在现有 `Browser` 扩展为内部实例协调器 + Host 配置/锁服务函数。任何新增 trait/管理器/注册表在 R3-B/C 实施时必须由真实第二消费者（例如多 Profile/多 Agent 或未来 MuxLayer 独立宿主）与依赖/安全/生命周期边界证明其必要性，禁止为图示提前建大型框架。