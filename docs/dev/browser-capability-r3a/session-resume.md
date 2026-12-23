# Session Resume 与连续性（专项 J）

> 结论先行：R1 观察的“同一 Agent Session 恢复后 Browser capability 激活丢失”在当前源码**仍然存在并已复现**（E06 与 E06-control，真实 Provider）。根因不是浏览器/Profile，而是普通 Chat Session 的 `SharedCapabilityActivation` 仅保存在 `Application.capability_activations` 内存 map；新进程（`leveler run --resume`、新 TUI 进程、daemon 重启）从空 map 建 engine。Goal 会话另有 `goal_capabilities` 持久表恢复，Chat 没有。恢复后模型 transcript 认为已启用，不再 `capability enable`，首请求只有 10 个基础工具（schema 2996），browser 3 工具不可见（schema 3900/loaded 904 在正常启用后的值），0 次工具调用，模型仍输出 “I'll click...” 并以 `Answered` 结束（False Completion）。同一 Session 若显式重新 `capability(enable browser)` 则立即可用并正常导航（E06-control 实测），说明浏览器功能/Profile 路径可用，缺陷是激活状态连续性。

## 1. 九类事实：持久 / 重新验证 / 仅当前进程

| # | 事实 | 持久化？ | 新进程恢复方式 | 当前结果/证据 |
| --- | --- | --- | --- | --- |
| 1 | 浏览器能力已安装（代码+OS 浏览器） | 安装是宿主事实；验证缓存不持久 | 每进程 `discover`/OS 查询；工具注册按 `has_supported_candidate || has_live` | 恢复进程 browser catalog `available=true, permitted=true, exposed=false`（E06 resume surface 仅 10 工具） |
| 2 | 已发现可使用浏览器 | 进程内 `DiscoveryReport`；不持久 | `refresh_discovery` 读取 OS/配置；R2 不持久“已验证” | 重新发现成功（若无新候选变化） |
| 3 | Browser 工具已启用（capability activation） | **普通 Chat：否**；Goal：`goal_capabilities` 表 | 需要持久化 session 激活并在 `for_session` 时恢复；当前新进程为空 | **失败**（E06/E06c）；同进程下一 Turn/TUI daemon 内保留；Goal 可恢复 |
| 4 | 模型当前能看到工具 | 由 3 推导每请求 `CapabilityDisclosure::exposed` | 新进程首请求不暴露 browser_* | **失败**（surface events: active_capabilities=[], tool_count=10, schema 2996；正常启用后 13/3900/loaded 904） |
| 5 | BrowserSession 已创建（Live） | 否（内存 `Live`） | 不能跨进程恢复对象；新进程仅在 navigate 懒启动新 Live | 不可恢复；旧 TabId/Refs 丢失 |
| 6 | 浏览器进程仍存活 | 否（宿主子进程组；宿主退出即关） | CLI/TUI 进程退出→shutdown 关闭；Desktop daemon 进程留存则仍存活（30min idle）；Server 进程留存 | CLI resume 场景无存活进程；daemon 内切换会话/Browser 保留 |
| 7 | 自动化协议连接仍有效 | 否（WebSocket 进程内） | 仅同进程；新进程不可附挂旧 CDP 端点（随机端口、无持久 endpoint 契约） | 不恢复；需新实例 |
| 8 | 原有页面仍然存在 | 否 | 浏览器进程关闭即丢失；即使 Profile 重开不恢复页面（E02） | 不恢复；需重新 navigate/snapshot |
| 9 | 持久化 Profile 仍然存在 | **是**（文件系统 `<state>/browser/profile`） | 新进程同一 repo/LEVELER_HOME 复用目录；登录数据由浏览器写盘（修复 flush 后可靠） | 目录存在；localStorage/IDB 复用（P07/E01）；cookie 受 R3A-I-01 竞态影响；无 `logged_in` 持久标志 |

结论：只有（9）应持久；能力安装/发现可重新计算并验证；激活状态应属于 Session 持久权威（不是 Profile）；BrowserSession/进程/协议/页面只在当前进程有效。恢复必须重新建 instance/session 与页面，不能假装旧页面/旧 ref 仍在。

## 2. 场景 A–M 逐项（当前行为与目标）

| 场景 | 当前 | 目标（R3） |
| --- | --- | --- |
| A 同 Turn 多次 Browser 调用 | 复用同一 Live、tabs、active；P01 turn1 5 calls 正常 | 保持 |
| B 同一 Agent Session 下一轮（同进程） | App 内存激活保留；同 Browser Live/tab 保留；P01 turn2 在 tab-2 上看到 turn1 填写的 Name 并提交成功；P03 turn2 list_tabs→select_tab→snapshot 找回 turn1 两个 tab | 保持（跨 Turn 的 BrowserSession/实例持续到 Session 结束或空闲策略） |
| C 用户按 Esc 取消当前任务 | 工具 `select!` 返回 cancelled/drop future；浏览器保持 Live；不关其他任务；P04/E07；已接受但未投递消息由现有 Runtime `promote_pending_inputs` 晋升（`interactive.rs:5635-5737`），不得被 Browser 回收打断 | 保持现有 Runtime 契约：Browser 清理只随 BrowserSession/Instance 租约，不因单次取消/消息晋升改变；取消结果标注可能已执行 |
| D Esc 后已接受未投递消息进入下一轮 | 现有 Runtime 持久输入日志 promoted 行 + promotion driver；TUI reducer 测试覆盖（`pending_input_tests.rs:1339+`）；Browser 不参与该队列；P04 后续新任务正常，无 Browser 资源干扰 | 保持；不建 Browser 专用消息队列/Resume Loop |
| E Desktop 切换会话 | 同 daemon App/Browser 共享；其他 Session tabs 保留内存；当前 Session 激活在 App 内存 map | 各 Session 独立 BrowserSession/临时 Profile/实例；切换会话不关闭其他 Session 实例；持久 Profile 按租约 |
| F Desktop 关闭窗口后重开 | 客户端 detach；daemon 存活 30min；浏览器保留；重开可继续 | 保持（有效 BrowserSession 不因 UI 关闭销毁）；daemon 过期按策略关闭实例，页面丢失但 Profile 保留；状态准确显示已关闭 |
| G CLI 退出并恢复历史 Agent Session（`leveler run --resume` / TUI `resume`） | 新进程：激活丢失（E06）；浏览器可重新启动但需模型自发 enable；Profile 数据可复用 | Chat Session 激活随 Session 恢复（不改变权限/可用性重算）；工具可见；新 BrowserInstance/Session；页面需重开（明确告知模型/用户无旧页面）；不自动重放未知副作用 |
| H Host 正常退出 | 所有 Browser shutdown（存在 cookie flush 竞态）；会话中断由 Runtime 结算 | 优雅关闭所有自有实例/释放锁/flush；Profile 保留；Session 持久事实可恢复；不重复副作用 |
| I Host 意外退出（崩溃/SIGKILL） | Browser 内存事实丢失；子 Chrome 可能孤儿（实测）；Runtime 启动恢复把无终态前台调用投影 unknown；不自动重放 | 孤儿浏览器按守卫/回收清理（复用进程守卫）；Profile 锁 OS 释放；下次启动提示/恢复；无终态动作 unknown、不重放；Browser 激活从 Session 恢复 |
| J Server 客户端断线重连 | Turn 继续（Runtime）；SSE 重连 snapshot；Browser 仍 Live 在 Server 进程内（同进程内未丢页面） | 保持；多用户/单租户边界明确；跨 Server 重启同 G/I，页面需重开 |
| K 浏览器被用户手动关闭 | Live.disconnected；状态 Disconnected；旧 refs 失效；下一次 navigate 重建；P06 模型重试成功（GET 幂等） | 明确 `BrowserClosed/Disconnected`，无自动重放；重建仅在新 navigate/显式恢复；持久 Profile 保留 |
| L Browser Backend 断线（进程存活连接死） | `status` 报 Disconnected；`ensure_live` 检查 `gone` 替换旧 Live（关闭旧进程）再启动；不重连旧 CDP | 同 K；保证旧 refs/页面不生效；旧实例回收（若不响应则强制回收）；不静默继承旧状态 |
| M Browser Profile 保留但原进程已退出 | 目录在；新 Browser 使用同目录；localStorage/IDB 复用；cookie 受 flush 竞态；profile 仍被其他进程持有时 exit 21 | 新实例复用 Profile（修 flush/降级/锁）；不恢复页面/连接；不推断登录态；若被占用返回 ProfileBusy |

## 3. 根因定位（证据链）

1. `Application.capability_activations: HashMap<String, SharedCapabilityActivation>` 在 `assemble_inner` 初始化为空（`leveler-app/src/lib.rs:1176,1678`）；`capability_activation_for(session_scope)` 仅按进程内 map 取/建（`lib.rs:1246-1258`）。
2. `compose_tool_surface` 每轮用该 cell 构建 `CapabilityDisclosure::for_session(available, permitted, activation)`（`lib.rs:3099`）；`exposed(id) = available && permitted && (default_active || active)`（`agent/src/capability.rs:351-355`）。Browser 不是 default_active（App 默认仅 Secrets/HostInteraction，`lib.rs:3115+`）。
3. `capability(enable browser)` 对无 Goal 绑定的 Chat Session 走 `SharedCapabilityActivation::insert_session`（`capability.rs:466-489`），纯内存；Goal 才有 `enable_capability` 持久行 + `bind_goal` 恢复（`capability.rs:489-539`，`storage/goal_store.rs`）。
4. `leveler run --resume` 新进程 `Application::assemble(layout)`（`run_cmds.rs:1953`），`resume_prepare`/`resume_in_session_with_instruction` 使用新的空 App map；代码注释“Resume reloads collaboration and active capabilities from durable state”（`run_cmds.rs:1952`）对 Chat Session 的 active capabilities **不成立**（只对 collaboration/Goal 成立）。
5. E06 实测：首请求 `tool_surface_changed reason="initial" active_capabilities=[] tool_count=10 schema_tokens=2996`（无 loaded_schema_tokens）；模型未调用 capability，0 tool calls，final 承诺点击，`stop_reason=Answered`。E06c 同样（`Continuing with the browser tools — opening the form page.`）。E06c-control 同 Session 加显式 enable 后：`capability enable` → `browser_tab navigate /form` → snapshot 成功。

## 4. 目标设计（不新增第二套持久化 Session 事实/消息队列）

- **Browser 激活属 Session 状态**：由既有 Session 持久权威（`sessions.db` 的 session 行/扩展或既有 session runtime config）记录 Chat Session 已激活的 capability ids（与 Goal 的 `goal_capabilities` 语义分开但统一通过 `CapabilityDisclosure` 读取；不放 Profile/浏览器）。恢复/每轮仍重新计算 `available`/`permitted`（权限变窄/候选消失时自动不暴露，不把激活当授权）。不新增“第二套状态机”，只是把当前已有内存 session cell 持久化并读回。
- **恢复后的真实投影**：工具在下一次请求前恢复暴露（模型可见）；若 `available=false` 因浏览器无候选或配置失效，catalog 必须给出 `available:false` + detail（保持 R2）；模型已激活但当前不可用不得伪暴露，并在恢复提示/工具错误说明原因。
- **BrowserSession/Instance 不假装恢复**：恢复进程创建新的 BrowserSession/新 Instance（懒启动），页面/Tabs/Refs 为空；模型在调用时如果需要旧页面必须重新 navigate/snapshot（工具结果/上下文恢复提示不能声称旧页面仍在）。可在 `read_project_rules`/resume notice 中给出 Host-known 事实“浏览器已关闭；Profile 数据保留”（不暴露内部路径），无需模型猜。
- **副作用语义**：恢复不自动重放任何中断调用；若上次存在已派发未知结果的浏览器动作，Runtime 既有 interrupted/unknown 结算与恢复门禁保留（不新增浏览器专用机制）。工具结果对 cancel/timeout/disconnect 应明确“可能已执行”，见 side-effect-integrity.md。
- **边界**：`leveler-browser` 不持久化 capability 激活；App/Agent 负责。Profile 管理不承担登录态恢复判断。
- **独立修复优先级**：该缺陷与 Profile 重构无关，建议 R3-B0 优先修（小改动即可消除 False Completion 与恢复断层），并用 E06 场景转绿验收。

## 5. 验收（R3-B0）

- CLI：`leveler run` 启用 browser 完成页面任务 → 进程退出 → `leveler run --resume <same-session>` 新进程新任务：首/首轮模型请求工具列表含 `browser_tab/act/inspect`（loaded schema 904）；工具调用发生，真实页面任务完成；不再出现 0 tool calls + Answered 承诺。
- TUI `resume` 新进程同 Session 同样恢复；桌面 daemon 重启后同 Session 恢复。
- 权限/可用性负向：恢复到 Restricted/Auto 时仍受当前权限/NetworkScope 约束；浏览器被卸载/配置失效时 catalog 显示 unavailable detail 且工具不暴露；不因为持久激活绕过审批或默认权限。
- 不新增第二套队列：Esc 晋升与 P04 正常；已投递消息不重复执行；页面/Tabs 不伪造恢复（新 navigate 新 tab，旧 tab id 不可用）。
- 真实 Provider E06/E06c 样本复跑 + 单元测试锁定 `for_session`/恢复持久激活语义。