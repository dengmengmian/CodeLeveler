# 多 Agent 隔离与并发（专项 G）

> 结论先行：当前实现 = **方案 A 的弱化版**：所有 Agent 共享同一个浏览器进程与同一个项目持久 Profile，只用 `session_scope` 做 Tab 所有权；`adopt_new_tabs` 无 opener 归属；父/子 Agent 共享 `session_scope`、active tab 与 capability 激活（P05b 真实复现）。E04 证明同一 Chrome 进程的 BrowserContext 可以隔离 Cookies/LocalStorage/IndexedDB 且创造成本极低（~2.3ms），但 Context 是临时/隐式 incognito，**不能承载持久 Profile 登录态**（重启后全丢）。E03/E05 证明独立 Profile/进程可真正隔离且同 Profile 无法双开（Chrome exit 21）。推荐 **方案 D/E 混合**：Profile 层拥有数据身份（持久/临时）；每个 BrowserSession 默认绑定独立临时 Profile + 独立 BrowserInstance；持久 Profile 同一时间只允许一个 Instance + 独占租约；浏览器进程不跨未授权 Agent 共享；不采用 BrowserContext 作为持久 Profile 机制，保留为未来可选优化（仅当真实并发成本证明需要且补足 Safari/故障隔离差距）。

## 1. 15 个并发场景逐项评估（当前 vs 目标）

| # | 场景 | 当前生产行为（源码/实验） | 目标设计行为 | 差距/阶段 |
| --- | --- | --- | --- | --- |
| 1 | 同一 Agent 同时操作多个 Tab | 支持：同 `BrowserSessionId` 一个 active tab 切显/快照；多个 Tab 共享 cookies | 支持：同一 BrowserSession 内多 Tab/active；per-tab 操作串行或明确并发保护 | 保留（补并发 snapshot/act 保护）R3-B |
| 2 | 同一 Agent 希望使用两个不同 Profile | 不支持：无 Profile 概念；只能切产品关旧浏览器 | 支持：同一 BrowserSession 可通过 Host 暴露的多个环境候选/子任务租约使用两个 Profile（各自 Instance），需明确同时操作接口；最小阶段可支持顺序/按工具调用环境选择 | R3-C |
| 3 | 父 Agent 与子 Agent 操作不同页面 | **当前失败**：父子共享 session_scope/active tab；P05b 子 navigate 把父 tab-2 从 `/a` 改成 `/form`，父随后看到 Form；父子 Snapshot 互相 bump generation | 子 Agent 获得独立 BrowserSessionId（如 `parent_session:agent:<agent_id>`），默认独立临时 Profile/Instance；父页面不受影响；如需协作页面需显式交接/授权 | R3-B（核心修复） |
| 4 | 两个子 Agent 同时启动浏览器 | 当前：同 App 同一 Live；并发启动被 `live` Mutex 串行；tabs 混杂、active 共享、refs 相互失效 | 各自独立 BrowserSession + 临时 Profile/Instance 可真正并行；启动预算/并发上限由 Host 配置（不新增通用调度器，可复用现有 sub-agent 并发 permit） | R3-B |
| 5 | 两个 Agent 同时请求同一持久 Profile | 当前：同 App 共享同一 live 进程/Profile（无 occupancy 概念）；不同进程第二 Chrome exit 21→`LaunchExited` 420ms | 第一持有独占租约；第二请求返回结构化 `ProfileBusy`（占用者 Session/状态），不自动重启/不共享 cookies、不删锁、不复制 Profile；可选择等待经既有 Runtime 取消/权限流程或换 Profile，不无限等待 | R3-B/C |
| 6 | 两个 Agent 分别使用不同 Profile | 当前无多 Profile；两个独立 process/homes 可各自运行（E03 raw 证实不同 Profile 并行隔离、互不关闭） | 支持：各自独立 Instance；关闭/取消一个不影响另一个（E03/E07 已证原始能力） | R3-C |
| 7 | 两个独立 CLI 同时请求同一 Profile | 当前：两边各自创建浏览器同 `--user-data-dir`；Chrome singleton 第二 exit 21；生产先删 `DevToolsActivePort` 影响第一（E05） | Host 锁先拒绝第二者 `ProfileBusy`；不触碰第一者端口文件；OS flock 崩溃自动释放 | R3-C（R3A-I-09） |
| 8 | Desktop 与 CLI 同时请求相同 Profile | Desktop daemon 持有 Browser/Profile；另一 CLI 独立进程同 project state Profile → 同 7 的 singleton 冲突 | 同 5：锁跨进程，Busy 反馈；若仅 Desktop UI 手动面板则是 Electron 独立视图，不与 Agent Browser 共享 | R3-C |
| 9 | Server 中两个用户请求同名 Profile | 当前 Server 单实例单 home：所有 token/session 共享同一 Browser/Profile（无 per-user 命名空间） | 明确 Server 单租户部署限制；多用户必须 per-tenant home（进程隔离）或后续 per-user Profile 授权；同名 Profile 跨租户不共享 | R3-D（文档+边界，真实多租户不在本轮实现） |
| 10 | 一个 Agent 取消时其他 Agent 继续 | 当前：取消只 drop 本调用 future，不关浏览器；P04 取消后同一 server 后续任务成功；E07 另一 Browser 实例不受影响 | 保持：取消只结算所属 BrowserSession 调用/释放其临时租约；不得关闭其他 Session 的实例 | R3-B（+明确结果未知语义 R3-D） |
| 11 | 一个 Agent 关闭窗口时其他 Session 继续 | 当前 Headed 尚无；关闭整个 Browser（shutdown）会关所有 Session（共享）；没有 Session 级关闭 | 关闭属于某 BrowserSession 的窗口：若该 Session 独占实例则实例结束（持久 Profile 保留）；不影响其他 Session 实例；若共享实例（仅显式授权策略）关闭窗口等同实例结束，需所有使用者知晓 | R3-B/C |
| 12 | 浏览器异常退出 | 当前：`status()` 报 Disconnected；后续 navigate 在 `ensure_live` 丢弃旧 Live 重建；旧 tabs/refs 丢失；P06 模型重试 navigate 成功新实例；宿主 SIGKILL 留孤儿 | 仅影响对应 BrowserInstance/Session；实例标记 lost，其他 Session/Instance 不受影响；恢复只重建新实例、不自动重放未知副作用；孤儿由守卫回收（R3-B/D） | R3-B/D |
| 13 | 进程仍存活但连接断开 | 当前：`Connection.dead`/`is_live=false`→`status` Disconnected；下一次 navigate 关闭替换（`ensure_live` gone）；不会尝试重连现有 CDP 端点 | 不自动重连已失效协议端点（CDP 随机端口/端口文件不可靠）；保留进程回收/关闭语义，明确 Lost；新实例复用 Profile | R3-B/D |
| 14 | Popup/新窗口由异步页面产生 | 当前：`sync_targets` 发现 target；`adopt_new_tabs` click 后把所有未知 target 归给点击者（E09 复现 B 延迟 popup 被 A 收养）；`window.open` + autoAttach 导致 CDP 15s 超时（E09b） | 归属用真实结构化事实（CDP `Target.attachedToTarget`/`targetInfo.openerId`/`Page.windowOpen` 与 BrowserSession 操作关联）；无法确定时创建 owned 新窗口或返回不确定，不凭“未知即我”；window.open 冻结缺陷先修 | R3-B0 |
| 15 | 切换浏览器产品时存在其他活跃使用者 | 当前：R1 已加 `Conflict`：其他 Session 在共享 Live 有 tabs 时拒绝并保留旧浏览器（`session.rs:479-529`）；但同 Session 切换会关闭旧 tabs 且无说明；其他 Session 无 tabs（只启动过）允许关闭 | 产品切换是环境候选选择；不同 Profile/Instance 天然独立，不关闭他人实例；若显式共享同实例，切换拒绝/需释放；不静默替换 | R3-B/C |

## 2. 方案 A–E 对比（统一维度）

| 维度 | A 共享进程 + Tab 所有权（现状增强） | B 共享进程 + BrowserContext | C 每 BrowserSession 独立进程/Profile | D 分层 Profile/Instance/Session/Tab；按策略复用/隔离（推荐） | E 其他更简方案（现状+补丁） |
| --- | --- | --- | --- | --- | --- |
| 数据隔离 | Cookies/LocalStorage/IndexedDB 全共享 | Context 间 cookies/LS/IDB 隔离（E04） | 最强（独立 user-data-dir，E03） | 临时任务默认每 Session 独立 Profile；持久 Profile 独占实例 | 无隔离，仅 tab |
| Cookies 隔离 | ❌ | ✅（仅同进程临时上下文） | ✅ | ✅ | ❌ |
| LocalStorage/IDB 隔离 | ❌ | ✅ E04 | ✅ E01/E03 | ✅ | ❌ |
| 页面状态 | 共享 live，active 冲突 | 每 Context 独立页面（需限制 target 到 context） | 独立 | 独立 | 冲突 |
| Tab ownership | `session_scope`，无 opener（误收养） | 需补 owner/context 映射 | 按 BrowserSession 独立 | BrowserSession + opener 事实 | 同 A |
| Profile 冲突 | 无锁，跨进程 exit 21 | 同左（仍单一 Profile 进程） | 同 Profile 仍单实例（需锁） | Profile 独占锁 + `ProfileBusy` | 需加锁 |
| 进程启动成本 | 最低（一次 326ms） | 低：新 Context 2.3ms，但新页仍需渲染进程 | 每 Session 约 +346ms（第二个实例中位） | 临时每 Session 启动约 0.3–0.4s；持久按需 | 最低 |
| 内存占用（footprint sum 口径） | 单实例 11 procs / ~779MB | 两 Context 15 procs / ~922MB（+2 tabs 同等 15/~870MB） | 两独立实例 22 procs / ~1.42GB | 与 C 相同按需，仅活跃 Session 占用 | 单实例 |
| 多 Agent 并行 | 可并行调用，但共享状态冲突 | 可并行，单进程串行/共享连接 | 可并行（资源允许） | 可并行，独立实例/租约 | 冲突 |
| 取消可靠性 | 只丢等待；影响范围大 | 中（关 Context 需协调） | 高：取消/关闭只影响本 Session | 高（Session 租约隔离） | 低 |
| 故障影响范围 | 所有 Session 一起挂 | 进程崩全挂 | 仅一个 Session | 仅一个 Session/Instance | 全部 |
| 浏览器崩溃恢复 | 全丢、重建 | 全丢、重建 | 仅该 Session 重建 | 仅该 Instance/ Session 重建 | 全丢 |
| CDP 适配 | 现有 | 需 Target.createBrowserContext、context-scoped targets/sessions、popup 归属；非持久 | 现有（可传不同 profile_dir） | 现有为主，不加新协议（Context 可选后置） | 现有 |
| WebDriver/Safari 适配 | 现有（窗口=tab） | ❌ Safari 无 Context；无法等价 | 单 Safari 实例仅 1 automation session（限制仍在），无法多 Session 并行 | Safari 明确降级：单实例/Headed-only；其余浏览器 C 策略 | 现有 |
| Server Mode | 多会话共享 cookies 风险 | 同左（同一 Profile） | 需每 Session Profile/Instance；Server 单租户仍需说明 | 单租户默认隔离临时 Profile；多用户仍需 per-tenant home | 同左 |
| Desktop 体验 | 切产品/多任务冲突 | 需解释 Context 概念 | 每个任务自然独立；Profile 管理清晰 | 与 C 类似，用户默认零配置 | 冲突难解释 |
| 零配置默认 | 维持现状但隔离弱 | 要改成每 Session incognito（破坏 legacy 登录共享） | 可用（每 Session auto ephemeral） | 可用（默认 ephemeral + legacy 兼容） | 维持现状 |
| Token/语义成本 | 最低 | 需模型/UI 理解 Context？可不暴露 | 低（模型只看到环境候选） | 低（Profile 选择由 Host 暴露） | 最低 |
| Runtime 耦合 | 低 | 需 Runtime 调度/上下文释放语义 | 中（BrowserSession 生命周期接入取消/结束） | 中：复用既有 session 生命周期/取消，不新增调度器 | 低 |
| 改动范围 | 小 | 中（协议适配 + Safari 无解 + 持久化无解） | 中大（多实例/锁/Profile） | 中大但可分层落地 | 小但治标 |
| 数据迁移 | 无 | 无 | 需兼容 legacy | 保留 legacy 目录、新 Profile 分离 | 无 |
| 长期维护 | 隔离欠债 | Context 非持久且平台差异（Chrome-only） | 简单清晰、跨浏览器通用 | 清晰分层，BrowserContext 仅可选 | 技术债 |
| 结论 | 不推荐（现状问题未解） | **不足以承载持久 Profile**，可作未来 ephemeral 优化 | 强隔离但缺少 Profile 复用模型 | **推荐**：满足持久/临时/多 Agent/跨浏览器/简单 | 不推荐 |

## 3. 推荐方案与理由（证据驱动）

**推荐方案 D（在现有 `leveler-browser`/Host 上演进，不是新服务）**：
- **临时任务**：每个 Agent Session（子 Agent 独立 scope）默认获得一个独立的临时 Profile 目录和专属 BrowserInstance；同一 Session 内多 Tab 共享该实例；Session 结束/cancel 释放临时数据。由此 E03 的隔离能力成为默认，多 Agent 无需用户配置。
- **持久 Profile**：用户显式创建；每个 Profile 同一时刻只允许一个 BrowserInstance（Host OS flock + Chrome singleton 后备）；BrowserSession 通过租约使用该实例；不同 Profile 各自独立实例并行；同 Profile 第二个使用者得到 `ProfileBusy`（不是自动共享/复制/重启）。
- **共享边界**：不默认让不同 Agent 共享浏览器进程；父/子 Agent 各自 BrowserSession（子默认临时 Profile，除非 Host 明确授权同一持久 Profile 且租约规则允许——同一时刻仍只能一个持有者）。同 Session 内跨 Turn 复用实例/页面（P01/P03）。
- **BrowserContext 不用于持久 Profile**：E04 证明它隔离有效但重启即失（incognito 语义），且 Safari WebDriver 无 Context；保留为未来可选“同进程多临时任务”优化，只有在真实并发性能数据证明必要且补齐故障/协议/持久语义时才考虑，不进入 R3 最小交付。
- **证据**：E03 独立 Profile 并行/关闭一处不影响另一处；E05 同 Profile 并发必须拒绝；E04 Context 非持久；P05b 共享 session scope 的真实破坏；E09 跨 Session popup 误属；E07/P04 取消失败范围。

## 4. 保持/新增/删除机制

- **保留并复用**：R2 discovery/candidate/identity/verification/capabilities 协商；CDP/WebDriver backends；Refs/Generation；Tab 所有权原则；取消 token；BrowserProcess 进程组回收；EnvSnapshot 环境白名单；Runtime session 生命周期与外部内容标记；`TempProfile` 0700/清理模式；现有 file-lock 原语。
- **调整**：`Browser` 单一 `Live` 改为 Host 组合下的多 BrowserInstance/BrowserSession 协调（仍由 `leveler-browser` 拥有协议/会话权威，不新 crate/服务）；BrowserSessionId 从父子共享改为父子独立；`adopt_new_tabs` 改为结构化 opener 归属；`snapshot` generation 提交语义；`shutdown` 改优雅等待；Profile 路径/锁/权限提升 Host Authority；Chat capability 激活持久化。
- **删除/淘汰**：无（不删除 R1/R2 能力）；不保留“同项目所有产品共用一个 Profile 目录”作为新默认；把 `resolve(None)` 的 Server 投影替换为共享事实 API（不是新增权威）。
- **最小可独立交付边界**：R3-B0 先修复 session 激活恢复、优雅 shutdown flush、window.open/autoAttach 与 adopt 归属/失败 snapshot 语义（均可独立小 PR，直接解决 Continuity/Reliability 缺陷）；之后 R3-B/C/D 分层落地所有权/Profile/模式/恢复，不要求一次性大重构。