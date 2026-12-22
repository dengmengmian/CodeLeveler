# Browser 异常退出与恢复

> 结论先行：当前浏览器状态（Live、Tabs/Refs/Generation/Observation、连接）全部是进程内内存事实。浏览器崩溃/被用户关闭/协议断开后，`status()` 报 `Disconnected`；下一次 `navigate` 在 `ensure_live` 里关闭旧 Live 并重建新浏览器实例（旧 tabs 全丢）。只有持久 Profile 目录保留。宿主 SIGKILL 不会回收浏览器进程组（实测孤儿 Chrome 存活并持有 Profile 锁）。恢复原则：**只重建可重建的运行时对象；不自动重放未知副作用；不伪造旧页面/旧 Ref 仍有效；Profile 数据仅在优雅 flush 后可靠。**

## 1. 现状与证据

| 事实 | 当前行为 | 证据/源码 |
| --- | --- | --- |
| 连接断线检测 | CDP WebSocket 关闭→`Connection.dead`→等待者 `Disconnected`；`Browser::status()` 调 `backend.is_live()` 后写 `Live.disconnected` 并返回 `Disconnected{browser,reason}` | `cdp.rs:120-180`、`session.rs:371-412`；R1 真实强杀测试 |
| 断线后的下一次操作 | 除 `navigate` 外操作返回 `Disconnected`/`Unavailable`；`navigate` 调 `ensure_live`：若 `live.disconnected.is_some()` 或 `!backend.is_live()` 则 `old.backend.shutdown().await` 后重新启动 | `session.rs:479-612` |
| 重建后旧 Tab/Ref | 新 `Live{tabs: new HashMap, active: new}`；新 tab id 从 `tab-1`、gen 从 0；旧 tab id 未知→`TabClosed`；但若字符串巧合（旧 tab-1 + gen 相同）旧 ref 理论上可能匹配新 DOM（R3-B 用 epoch 修复） | `session.rs:479-612,1517+` |
| 页面状态 | 不持久化；新实例不恢复旧页面（E02 实测） | E02 raw |
| Profile 数据 | 目录保留；localStorage/IndexedDB 在正常退出后保留；Cookie 受生产 shutdown SIGKILL 竞态影响（R3A-I-01）；异常退出可能留下未 flush 数据 | E01/E02/P07/raw |
| 被用户关闭（Headless 无窗口，Headed 未来） | 等价进程退出/连接断开；`status` Disconnected；无自动重连 | P06/E09b |
| 浏览器异常退出时在途动作 | 在途协议调用收到 `Disconnected`（若浏览器崩溃）或超时；动作是否已在页面/服务端执行无法由工具结果证明（E08/P04） | E08、P04、side-effect-integrity.md |
| 宿主崩溃/SIGKILL | `Application::drop` 不执行；`BrowserProcess::drop` 不执行；实测 Chrome 主进程+renderer 孤儿 ppid 1 继续存活 >5 分钟，持有 Profile singleton；等待本次手工清理 | `crash-orphan-observation.txt` |
| 同 Profile 并发/孤儿锁 | 第二 Chrome exit 21（E05 420ms）；生产 launch 预删 `DevToolsActivePort` 影响首实例文件；Chrome `SingletonLock` 需人工/正常退出释放，代码不删 | E05、profile-concurrency.md |
| 宿主正常退出 | TUI/run/serve/server 路径显式 `Browser.shutdown`；CDP `Browser.close` + 立即 SIGTERM/200ms SIGKILL（丢 Cookie 竞态）；WebDriver DELETE session + reap driver | `cdp.rs:569-590,1477-1485`、`webdriver.rs:641-652` |
| `window.open` 弹窗崩溃/挂起 | autoAttach 下 `Input.dispatchMouseEvent`/`Runtime.evaluate` 15s 超时，浏览器状态仍 Live，页面不可继续操作；需重启实例 | E09b |
| 模型对断线的理解（P06） | 第一次 navigate 在 kill Chrome 后返回 `browser session disconnected: ...`（tool error）；模型自动重试 navigate（GET /hang），新实例在 12.6s 后成功打开 LATE 页面并如实报告；无法区分“重试是安全的”还是盲目重试 | `evidence/provider/p06.json` |

## 2. 哪些状态可恢复 / 必须重建 / 不可恢复

| 状态 | 恢复类别 | 说明 |
| --- | --- | --- |
| 浏览器候选发现/已验证事实 | 重新计算/重新验证 | 每进程发现；验证按候选身份指纹；不持久“已验证” |
| Capability 激活 | 应从 Session 权威恢复（R3-B0） | 当前普通 Chat 丢失（E06）；见 session-resume.md |
| 持久 Profile 数据（cookies/storage） | 复用（浏览器自身管理） | 需先修复优雅关闭 flush；不保证登录在所有网站仍有效；不推断 logged_in |
| BrowserInstance（进程/连接） | 必须重建 | 进程死亡或协议断线不自动重连旧 CDP；新 navigate/显式恢复创建新实例 |
| BrowserSession（Tabs/Refs/Generation） | 必须重建（旧页面不恢复） | 恢复新 BrowserSession 实例，tabs 空；模型需重新 navigate/snapshot；旧 ref 必失效（epoch 保证） |
| 观察缓冲（Console/Network/PageErrors） | 丢失（重开后重新收集） | 不持久化；当前 target 关闭后 observations 未清理（内存问题需修） |
| 在途动作效果 | 未知（若已派发） | 不自动重放；由用户/模型重新观察页面或外部事实确认；非幂等操作禁止自动重发 |
| 中断 Turn/任务结算 | 由 Runtime 既有恢复/结算决定 | 无终态前台执行投影 unknown；不新增 Browser 专属恢复循环 |

## 3. 目标恢复流程（R3-B/D，不新增常驻服务）

1. **检测**：协议调用/事件发现断线；状态立即投影 `Disconnected/Lost`（不得显示 Live/Running）；记录结构化原因（kind + 脱敏 detail），区别于用户关闭/进程崩溃/协议错误。
2. **结算**：将该 BrowserInstance 标记 Lost；对属于它的所有 BrowserSession：其 tabs/refs 全部作废（epoch bump）、释放租约引用；在途调用返回类型化 `Disconnected`，对 effectful 动作标注 outcome unknown（见 side-effect-integrity.md）；不自动重试、不静默切浏览器/Profile、不自动清 Profile 数据。
3. **资源回收**：若进程仍存活（连接死/窗口关闭但进程在）按超时优雅关闭→强制回收；若是宿主拥有的子进程组，按现有 killpg/JobObject；若是孤儿（宿主重启后发现 Chrome 持锁）不得删 Chrome 锁/强杀未知进程；返回 `ProfileBusy/OrphanDetected` 与恢复指引（关闭该浏览器窗口或确认清理）；未来可复用现有 execution-host 孤儿清理守卫（Runtime SIGKILL 时杀自进程组；无法建立守卫时不启动——对 Browser 需评估平台实现，不能假称已具备）。
4. **重建**：仅在显式新操作（navigate 或 Host 打开环境）时创建新 BrowserInstance，复用 Profile（检查锁、版本降级、优雅启动）；继承 Profile 持久数据但新页面/Tab/Ref；模型看到 Host-known 事实“新浏览器会话已创建/旧页面已关闭/Profile 已保留”（不暴露内部数据）。
5. **重放禁令**：任何恢复/重连/“继续任务”路径不得自动重放非幂等页面动作；模型可重新 snapshot 观察；若页面已变/找不到目标，如实报告。
6. **多实例隔离（R3-B 起）**：崩溃只影响对应 BrowserInstance/Session；其他独立 Session/Profile 实例不受影响；`shutdown` 不再关闭他人的实例。
7. **窗口关闭（R3-C）**：Headed 用户关闭窗口→实例 Lost；Profile 优雅关闭（若进程正常退出可 flush；若用户强杀则依赖浏览器自身恢复）；UI 显示关闭状态；活动任务收到断线错误并停止/报告，不自动重开窗口。

## 4. 验收

- 真实强杀 CFT：`status` 立即 Disconnected；后续 snapshot/act 报错且不显示 Live；下一次 navigate 创建新实例；旧 tab id/ref 均失败（含 epoch 防重用）；Profile 数据按修复后的 flush 保留。
- 真实浏览器崩溃/断线（P06 回归）：模型得到类型化错误，不自动重放；不重复提交非幂等操作（需用 E08 场景验证）。
- 宿主 SIGKILL 后孤儿：检测/指引行为在 R3-D 给出可验收方案（平台守卫或明确 blocked），不以“自动清理”声明未实现行为。
- 多实例：杀 A 实例不影响 B 实例 tabs/操作；取消/关闭 A 不关闭 B。
- 负向：崩溃后不得显示 Live；不得删 Profile 数据/Chrome 锁自动“修复”；不得自动复用旧 ref 到新页面。