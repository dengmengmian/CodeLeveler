# 当前与目标架构

## 当前（R3 落地后）

```
Client / Test / API
  ├─ CLI (leveler run/tui/browser profiles)
  ├─ Desktop (Electron renderer → preload → main IPC → DesktopBridge CLI daemon)
  ├─ Server Mode (HTTP/SSE v1 → Application / InProcessRuntimeClient)
  └─ TUI (PTY, tool cells)
            │
            ▼
Product Host  products/codeleveler/leveler-app
  ├─ browser_profiles.rs: profiles.toml 读取/验证/增删改/删除数据/legacy 检测
  │    → 构建 BrowserHostConfig；版本观察者写回 last_browser_version
  ├─ Application: 单 Browser 句柄；capability fact 复用；reload hot-sync host config
  ├─ ExecutorFactory.browser_scope_cleanup → 子 Agent 完成时 close_session(scope)
  └─ Session 删除 → browser.close_session(scope)
            │
            ▼
Domain / Tools  domains/coding/leveler-tools + leveler-agent
  ├─ 三个原生工具 browser_tab / browser_act / browser_inspect（薄适配）
  ├─ ToolContext.browser_scope；子 Agent 通过 with_agent_id 得到 session:agent:<id>
  ├─ ExecutorFactory/Executor 的 ScopeCleanup 回调（无 Browser 类型依赖）
  └─ 副作用结果语义：not_sent / unknown / dispatched
            │
            ▼
Capability  capabilities/leveler-browser
  ├─ Browser (Candidate/Selection/Discovery/Verification)
  ├─ environment.rs: Mode/Kind/Binding/Ref/Version compare/Root & Marker/安全清理
  ├─ HostRuntime + BrowserSession ownership + Instance(owner/live) + per-instance locks
  ├─ Tab/Ref/Generation epochs + Popup opener attribution + Reconciliation
  ├─ CdpBackend (CDP + process group + orphan guard Unix + ProfileLock fs2)
  └─ WebDriverBackend (Safari opt-in；仅 Headed 能力协商)
            │
            ▼
Shared Runtime / Infrastructure（未引入 Browser 类型或产品语义）
  Generic Agent Runtime (leveler-engine-core / coding engine) · leveler-core EnvSnapshot/atomic
```

目标仍遵循批准方案 D：Candidate → Profile → Instance → BrowserSession → Tab/Ref-Generation 分层；不新增 crate/常驻服务/新 DB 表；Profile 配置权威在 Host（`browser/profiles.toml`），真实占用权威在 OS flock + 进程/连接事实，Tab 归属权威在 `Instance.live.tabs`（结构化 opener + session）。

## 设计要点

- **默认临时隔离**：top-level/child Agent scope 首次 browser 操作懒创建独立 Instance 与 ephemeral profile；不使用时 0 浏览器进程。
- **持久 Profile 独占**：Host 将配置环境映射为 `BrowserEnvironment`；每环境独立 `profile.lock`（fs2 独占），冲突 `ProfileBusy`，不杀已有实例。
- **只读/写入分离**：Profile 数据根由 Host 拥有，managed 目录 0700、文件 0600、owner marker、symlink 拒绝；删除数据仅对受管理 container 做隔离式删除。
- **恢复**：Session 环境选择持久化为环境 id；恢复时按当前授权/绑定/占用/版本重校验；Capability 激活沿用 R3-B0 持久化（首个 Provider 请求即暴露 Browser 工具）。
- **副作用安全**：Tool 在派发前后区分取消；未知不自动重放；Browser crash 不丢失未知语义；后续需显式页面/服务端验证。
