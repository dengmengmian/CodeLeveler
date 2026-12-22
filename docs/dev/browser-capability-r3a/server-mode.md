# Server Mode 生命周期与隔离审计

> 结论先行：Server Mode 是单实例、单 home、单 workspace 的产品 Host 适配层（`leveler-server`），复用 `Application` + `InProcessRuntimeClient` + `prepare_daemon`（`server/host.rs`）。一个 Server 进程内唯一 `Application`/唯一 `Browser`：**所有 HTTP token 创建的 Session 共享浏览器进程与同一项目持久 Profile**；客户端断线不关闭 Browser；drain/停止时经 `finish_daemon_retirement`/`Quit`→`finish_shutdown` 关闭 Browser。没有 Profile 管理端点，没有 per-user 隔离。另外 `/v1/capabilities` 仍用 `browser.resolve(None)`（product-only），对开放候选（product=None）会误报不可用。目标结论：Server 部署明确单租户边界（per-tenant LEVELER_HOME/进程或后续 per-user Profile 授权）；共享事实 API 修正投影；不新增集群/多用户调度系统。

## 1. 真实源码事实

| 方面 | 当前实现 | 位置 |
| --- | --- | --- |
| 进程/组合 | `ServerHost::start` 组装 `Application::assemble_for_home`、`InProcessRuntimeClient`、`prepare_daemon`、HTTP axum + Unix socket；单 home 独占锁 `server_lock()` | `products/codeleveler/leveler-server/src/host.rs:116-267`、`leveler-coding-core/src/home.rs:184-190` |
| 认证/作用域 | Bearer token（read<write<admin）、严格 DTO、Idempotency-Key、命令 allowlist（policy.rs）；无 per-token 用户命名空间/数据隔离 | `docs/SERVER_MODE.zh-CN.md` 第 2-4 节、`server/policy.rs` |
| Session 与 Browser | `POST /v1/sessions` 创建 session；每个 session 的 `session_scope` 作为 BrowserSessionId；所有 session 共享同一 `Arc<Browser>` 与 Profile 目录 | `app/src/lib.rs:1623-1627`、`app/src/session.rs`、`tools/browser.rs:67` |
| `/v1/capabilities` browser 投影 | `let browser = state.app.browser().resolve(None)` → Ok(product) / Err(error)；`resolve()` 要求 `target.product` 为 Some，开放/自定义候选 product=None 时返回 `Unavailable("selected candidate has no built-in product id")`；而 App 工具可用性使用 `has_supported_candidate() || has_live_session()`（支持开放候选） | `server/http/mod.rs:531-563`；对照 `app/src/lib.rs:2852-2898`；R2 architecture 明确支持 product=None 开放候选 |
| Browser 生命周期 | 客户端 SSE/HTTP 断线不关闭 Browser（Runtime Turn 可继续）；Server drain：`wait_for_quiescence`→`finish_daemon_retirement`（`finish_shutdown(false)`→`browser.shutdown()`）；强制路径 `send(ClientCommand::Quit)`→`interactive.rs:11645` `finish_shutdown(true)`→`browser.shutdown()` | `server/host.rs:287-360`、`interactive.rs:2188-2228` |
| 宿主异常退出 | 同 CLI：`BrowserProcess::drop` SIGKILL 或孤儿存活；无服务器级孤儿守卫恢复 | `crash-orphan-observation.txt`、`browser-recovery.md` |
| Profile/数据 | 无 `/v1/profiles` 或浏览器 Profile 管理端点；`/v1/capabilities` 不暴露 Profile/路径；home/workspace 路径在错误中做 sanitize；无 per-user Profile | `server/http/mod.rs`、`SERVER_MODE.zh-CN.md` §6 |
| 多 Session 并发 | 并发 turn 可同时调用 browser tools；`Browser.live` Mutex 串行启动/短锁；后端操作可以并发于共享浏览器；同一 Session Tab ownership 按 session id；**不同 Session 的 cookies/localStorage 共享同一 Profile** | `session.rs:74,479-612`；`multi-agent-isolation.md` |

## 2. 本轮真实 Provider / Server Mode 证据

- 用 `leveler server`（隔离 LEVELER_HOME/home/workspace，`--model taotoken/glm-5.3-taotoken --permission full-access --allow-full-access`, token 仅本地临时）执行：
  - P01：同一 Server Session 两轮消息（turn1 打开 /form 填 `ada`，turn2 点击保存）→Turn1 5 次工具调用、0 errors、0 POST；Turn2 无 capability enable 再调用（同进程激活保留）2 次工具调用，服务端 POST `name=ada`，模型确认 `SAVED name=ada`；页面/tab 跨轮保留（wall 10.22s / 5.46s，tokens 45911/25543）。
  - P03：turn1 打开 tab-2 `/a` + new_tab tab-3 `/form`；turn2 list_tabs→select_tab tab-2→snapshot 得到 "Session A"；全程 chrome 主进程数 1，`/a` 仅 1 次 GET；服务器停止后 0 进程。
  - P04：cancel 一个正在 navigate `/mutate-slow` 的 turn → `turn_cancelled`，工具结果 `browser operation cancelled`，服务端已记录 mutation；Chrome 保持 1 进程；同 Session 后续新任务 `/a` 成功（heading Session A）。
  - 这些证明 Server Mode 复用 Runtime 取消/会话机制，不新增第二套调度；也印证取消不关闭浏览器、副作用未知；但都是同一 token 同一 Session/单租户样本，未验证多 token 隔离。

## 3. 风险与目标策略

| 风险 | 影响 | 目标 |
| --- | --- | --- |
| 多 token/多用户共享同一 Profile（cookies/storage）| 用户 A 在 Session A 登录的网站，用户 B 用另一个 write token 新建 Session B 访问同站自动带 A 的登录态（不再需要 Tab 越权；Profile 是同一数据目录） | 明确 Server Mode 单租户部署约束（文档/配置/能力声明），多租户必须独立 Server 进程 + 独立 `LEVELER_HOME`/workspace；R3-D 如需多用户 Profile 授权，由 Host 为 token/用户分配 Profile 租约，禁止默认共享；不得在未隔离前宣称多用户安全 |
| `/v1/capabilities` 误报开放候选不可用 | API 消费方/UI 认为 browser unavailable，即使任务可用 | 与 App 共享同一事实 API（例如 `has_supported_candidate || has_live_session` + detail），不新增投影权威；加确定性测试开放候选默认场景 |
| 共享 Browser 跨 Session 干扰/取消 | 取消一个 Session 只影响调用；共享进程崩溃影响全部；FullAccess 可跨 Session Tab（E09） | 随 R3-B/C 每 Session/Instance/Profile 隔离；Server 中显式租约与 ProfileBusy；Full 契约保持但默认隔离减少共享面 |
| 断线/重启后 Browser 连续性 | 客户端断线不关 Browser（好）；Server 重启丢页面/激活（同 E06） | R3-B0 Chat 激活持久化；R3-D 恢复重建实例、不重放副作用；SSE 重连 snapshot 真实状态 |
| Profile 管理入口缺失 | Server 无法创建/打开专用 Profile；`leveler server` 无 headed 登录 | 保持 Server 无状态管理端点（单租户 Host 配置/本地 CLI 管理），或 R3-C 提供只读环境列表（不暴露路径/数据）；不引入远程任意文件/进程控制 |
| Server 错误/日志 | `capabilities_body` sanitize；`LaunchExited` 错误含本地路径；模型工具错误 “browser …” 可能带 stderr 路径（R2 脱敏仅 basename 程序路径）| R3-C 中性错误与路径脱敏；Server 错误不泄 Profile 路径/数据；外部 API 错误已 sanitize |
| 无桌面 Server Headed | 当前只支持 CDP headless；若实现模式需明确 Unsupported/环境失败 | `browser-modes.md` 规则：不静默降级，不启动假窗口；Server 默认 Headless 环境 |

## 4. Server Mode 生命周期矩阵（摘要）

| 事件 | Runtime/Server | Browser 实例 | Profile 数据 |
| --- | --- | --- | --- |
| 启动 | 绑定 home lock、恢复、HTTP/SSE ready | `NotStarted`；首次 browser 工具 navigate 懒启动 | 目录保留/按需创建 |
| 客户端创建/消息 | Session/Turn 运行 | 所有 Session 共享唯一 Live；同 Session scope tabs | 共享；冷启动/验证缓存进程内 |
| SSE/HTTP 断线 | Turn 继续；SSE 重连 snapshot | 不关闭 | 保留 |
| cancel turn | Runtime取消，工具 drop future；旧消息按既有 Runtime 语义 | 不关闭；副作用可能已发生 | 保留 |
| drain/优雅停止 | `finish_daemon_retirement`→`finish_shutdown(false)` | `Browser.shutdown`（优雅+reap）；Cookie flush 竞态修补 R3-B0 | 保留 |
| 强制停止 | `ClientCommand::Quit`→`finish_shutdown(true)` | shutdown | 保留 |
| SIGKILL/崩溃 | 启动恢复 unknown；不重放 | Chrome 可能孤儿；Profile 锁残留 | 保留；可能未 flush |
| Host 重启 | 新 Server；Session DB 恢复；激活丢失（E06 类） | 新实例，页面丢失 | 目录复用；Profile 锁需恢复策略 |

## 5. 验证与未验证

已验证：Server Mode 启停、P01 两轮同 Session、P03 多 Tab、P04 取消后续、0 进程残留；`/v1/capabilities` resolve(None) 源码缺陷确认（未构造 product=None 实机 API 响应，列为源码确认/待 R3-B0 测试）。
未验证：多 token 跨用户登录泄露实机试验（源码证明共享 Profile）；Linux/Windows Server；Server headed；远程/容器无桌面环境；Server Mode 下真实 Desktop 连接（Desktop 使用 serve 本地 daemon 不是 HTTP server）。