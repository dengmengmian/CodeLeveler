# 同一 Profile 并发冲突（专项 H）

> 结论先行：同一持久 Profile 目录**不允许两个独立浏览器进程同时写入**。当前没有 Leveler 级 Profile 锁，只有 Chrome 自己的 ProcessSingleton：E05 显示第二个 Chrome 420ms 左右 exit 21，第一实例保持存活；但生产 `CdpBackend::launch_with_metadata_block` 在 spawn 前删除 `DevToolsActivePort`，会破坏第一实例的端口文件（不影响其既有 WebSocket）。目标采用 **选项 A（拒绝第二个独立启动并返回明确占用）** 为默认策略，复用现有 OS 文件锁/flock 原语，不建通用分布式调度框架；条件满足时允许同一 BrowserSession 对自有实例复用（非新租约），不自动共享/复制/排队重启。

## 1. 候选策略 A–E 评估

| 选项 | 含义 | 评估 | 结论 |
| --- | --- | --- | --- |
| A | 拒绝第二个独立启动，返回明确占用状态 | E05 证明浏览器自身已如此（exit 21）；但当前错误是底层 `LaunchExited` + stderr，无占用者/无 Session 语义、不区分可重试；且启动前删端口文件。补 Host 锁即可结构化 `ProfileBusy`，最简单安全 | **采用（默认）** |
| B | 满足所有权/权限时复用已有实例 | 若同一 BrowserSession 已有租约，天然复用；若另一 Session/Agent 想借用同一持久 Profile，会共享 cookies/页面并需跨 Session tab 所有权，违背默认隔离与“不自动获得另一 Profile 登录态”；仅能在 Host 显式授权共享策略且同一租约时成立，不作为默认 | 仅同 Session 自有租约复用；跨 Session 需显式策略（非本轮） |
| C | 由现有 Runtime 明确排队与资源协调 | Runtime 没有 Browser Profile 租约概念；排队可能无限等待、跨进程 CLI/Desktop 不共享 Runtime 调度；新增通用资源调度器违背简单优先与不新增调度系统红线 | 不采用；可在 UI 提供用户显式重试/等待提示，模型/任务不自动等待或重启 |
| D | 创建另一个独立 Profile | 默认复制/克隆持久 Profile 可能复制登录态（禁止）或新建空 Profile（静默切换账号环境，违反明确性）；只有用户显式创建/选择另一 Profile 才允许，不自动 | 仅当用户显式选择不同 Profile；不自动 |
| E | 要求用户明确选择 | 可作为 Busy 后的产品交互层（“被 X 占用，关闭或换环境”）；不替代结构化拒绝事实；CLI/Server 无交互时返回 Busy 由调用方决定 | 与 A 配合（UI 提示用户选择） |

## 2. 现有可复用机制审计

| 机制 | 位置 | 可复用性 |
| --- | --- | --- |
| OS advisory `flock`（`File::try_lock_exclusive` / `fs2::FileExt`） | `runtime/leveler-engine-core/src/runtime_boot.rs:39-55`（boot lock）；`domains/coding/leveler-execution/src/execution_host.rs:502-540`（execution host lock）；`leveler-execution/src/command/host_cache.rs:94-148`（scratch lock sidecar） | 直接复用为 `<profile_root>/<id>/profile.lock` 独占锁。进程死亡 OS 自动释放；锁文件可残留但 flock 证明存活；不依赖删除锁文件；不新增锁框架 |
| Runtime ownership / boot liveness | `leveler-engine-core/src/ownership.rs`、`runtime_boot.rs` | 用于关联持有者 BootId/RuntimeId 元数据（保留在锁旁只读信息）；不把 Browser Profile 生命周期并入 Runtime Turn 所有权 |
| BrowserProcess 进程组 / JobObject | `cdp.rs:479-607` | 作为实例归属与回收；锁在实例存活期间由 Host 持有，不与 Chrome SingletonLock 混同 |
| Runtime cancellation | `tools/browser.rs` select、`interactive.rs` task_cancel、`promote_pending_inputs` | 取消只取消本次调用；不用于抢 Profile 锁或关闭其他所有者 |
| Host lifecycle | `interactive.rs:2203-2228`、`run_cmds.rs`、`server/host.rs` | 宿主退出时关闭所有自有 BrowserInstance 并释放锁；Server/CLI/Desktop 同策略 |
| Chrome SingletonLock | 浏览器自身（profile 根 `SingletonLock`） | 作为第二道防线保留；Host **绝不删除/绕过** Chrome 锁文件（含崩溃残留），仅自身锁恢复 |

结论：不需要新增通用资源调度/分布式锁；一个 Profile 目录上的 OS 独占 flock + 实例内存注册表即可。

## 3. 冲突流程（目标）

```text
BrowserSession S 请求使用 Profile P（或自动 ephemeral E）
  ├─ ephemeral：Host 创建/复用 S 专属临时目录（同 Session 跨 Turn 复用）
  │     └─ 不与其他 Profile 冲突；同 Session 内串行/复用自有实例
  └─ persistent P：
      ├─ 若 S 已持有 P 的租约（同 Session 跨 Turn/多次调用）→ 复用既有实例
      ├─ 若 P 被其他 Session/进程持有（flock 失败）→ 返回结构化 ProfileBusy {
      │       profile id/display name (无路径), owner label (session short id / Desktop manual),
      │       retryable: false? 条件性，不自动等待/重启/复制 }
      │     UI 可提示“已被 X 使用：关闭对方或选择其他环境”；CLI 返回非零错误；
      │     模型得到结构化错误（不知道路径，不自动换 Profile）
      ├─ 若锁可用：创建实例锁+owner marker → 启动浏览器（同 Profile/模式）→ 租约
      └─ 启动失败：释放锁；保留持久 Profile 数据；不删除目录；下一次可重试
```

- **严格禁止**：两个独立浏览器进程无协调写同一 Profile；自动删除 Chrome `SingletonLock`/Profile 锁；强制关闭其他使用者；未经授权复制带登录数据 Profile；静默切换账号环境；无限等待资源释放（不自动排队）；冲突后自动重启整个 Agent。
- **进程冲突的经验修正**：Host 锁必须在任何删除 `DevToolsActivePort`/创建目录动作之前获取；失败时不得执行 `remove_file` 或 `create_dir_all` 触碰他人目录（修复 R3A-I-09）。
- **崩溃恢复**：持有者进程死亡→OS 释放 flock；下一次获取锁成功即可启动。若 Chrome 孤儿仍存活持有 SingletonLock，启动会快速 `LaunchExited`（exit 21）；应把这种情形映射为结构化 `ProfileBusy/StaleOrphan` 与恢复指引，而不是通用启动失败；不自动删除 Chrome 锁/不自动强杀（除非 Host 拥有并能证明是自进程孤儿，如运行时守卫；R3-D 设计）。
- **同 Session/父子**：同 BrowserSession 复用自有租约；子 Agent 使用独立 BrowserSession，不自动继承父持久 Profile 租约（默认得到自己的 ephemeral；若 Host 显式授权同 Profile 且父已释放/允许共享则按租约表规则，仍不支持两个进程/两 Session 同时写同一目录）。
- **UI/CLI**：Desktop 显示“使用中（哪个任务/会话）”与关闭入口（关闭当前使用者的浏览器）；CLI `leveler browser ...` 诊断/测试连接必须使用独立临时 Profile，不碰项目 Profile（R2 已如此）；未来 profile 命令需返回结构化 Busy 退出码。

## 4. 验证（当前 E05 + 目标验收）

已做（E05，当前生产）：
- 同 Profile 第二 Chrome 启动：raw exit 21（`Failed to create .../SingletonLock: File exists`），第二进程约 420ms 返回；第一进程健康，后续导航正常；第二退出后第一仍 Live；正常关闭第一后可重启成功；0 残留。
- 生产 `Browser` API（E05_PROD）：第二 `navigate` 返回 `LaunchExited` exit 21（含 Chrome stderr、本地路径）；`DevToolsActivePort` 已被第二 launch 删除（`port_file_before=true -> after=false`）；第一 `status` Live 且 `navigate`/`snapshot` 成功；`shutdown` 后重启成功，0 残留。
- 未做：两真实 Agent 同时请求同 Profile、父/子同 Profile 冲突、Desktop+CLI 同 Profile 冲突（设计目标验收在 R3-C 用双进程/双会话真实测试）。

R3-C 验收要点：
- 两进程同时打开同 Profile：第二个在 1 个工具错误内得到 `ProfileBusy` 结构化错误（非裸 `LaunchExited`），第一实例状态/端口文件完全不受影响；关闭第一后第二重试成功。
- 崩溃残留锁：kill -9 持锁进程→flock 自动释放，新进程可获取锁并启动；孤儿 Chrome 情形返回 `ProfileBusy/StaleOrphan` 指引，不自动删锁/不静默删 Chrome 数据。
- 负向：不得出现两个独立 Chrome 同 Profile 同时运行；不得自动复制 Profile；不得无限重试/等待。