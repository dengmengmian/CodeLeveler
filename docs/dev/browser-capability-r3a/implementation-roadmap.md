# 后续实施路线（R3-B0 ~ R3-E）

> 本轮 R3-A 只做审计/实验/设计，**不实施**任何阶段代码（R3_IMPLEMENTATION_STATUS=NOT_STARTED）。建议以 **R3-B0 独立小修** 先行（与 Profile 重构解耦、直接修复 Continuity/Reliability 高优缺陷），随后 R3-B（会话所有权/实例隔离）→ R3-C（Profile/模式/Desktop/CLI/工具环境）→ R3-D（恢复/孤儿/未知副作用/Server 边界）→ R3-E（统一候选/全量验收/本地 main 集成与清理）。每阶段：从最新本地 main 创建独立分支/worktree（含前阶段成果祖先校验），独立开发/验收/本地 main 集成；不 push/tag/release；不替换安装版；不覆盖并行专项成果。

## 阶段总览

| 阶段 | 主题 | 主要问题 | 依赖 | 预计规模/风险 |
| --- | --- | --- | --- | --- |
| **R3-B0** | 独立连续性/可靠性/弹窗修复（不依赖 Profile 架构） | R3A-I-01（cookie flush）、I-02（window.open/autoAttach）、I-03（Chat resume 激活）、I-04（adopt 归属）、I-05（失败 snapshot gen）、I-07（Server capabilities 投影）、I-12（中性文案残留，可选提前） | 仅当前 R2 源码 | 小–中；可拆多个独立提交/验收 |
| **R3-B** | Session Ownership & Isolation | I-15（单 Live 多实例）、I-06（父子独立 scope）、按 Session 默认临时 Profile/Instance 基础、BrowserSession 租约/多实例协调、取消/关闭局部化、Profile 锁占位（与 C 共享） | R3-B0（弹窗/生成/关闭/flush 已修） | 中–大；`leveler-browser` + App 协调；需严格架构门禁/真实并发验收 |
| **R3-C** | Profile & Browser Modes | I-09（锁/占用/降级）、I-11（跨产品禁止）、I-13（权限/路径安全）、I-16（四组合/Headed/持久/临时）、I-17/18（temp/持久、legacy 默认决策）、模型 environment token/UI/CLI | R3-B（Instance/Session API）+ 用户关键决策（默认 Profile/legacy 策略） | 中–大；Host 配置/UI/CLI/工具扩展；需 TDD + 真实 Desktop/CFT/Provider |
| **R3-D** | Continuity & Recovery | I-08（Server 单租户/隔离）、I-10（未知副作用语义）、I-14（孤儿/崩溃恢复）、Desktop 窗口/生命周期策略（I-19 决策）、恢复流程/epoch；跨进程/多入口一致性 | R3-B/C | 中；跨层恢复与真实错误注入验收 |
| **R3-E** | Final Integration & Validation | 统一候选、真实 CFT/Headed/多 Agent/持久登录/取消恢复/性能/跨平台缺口记录；文档更新；本地 main 集成/清理 | 前三阶段全部 PASS 或明确缺口 | 验收阶段；不新建架构 |

（I-21 CUA / I-23 ego Skill / I-27 CUA page 属独立专项或合理边界，不纳入 R3 原生实现；仅保持边界与文档。）

---

## R3-B0：独立连续性/可靠性修复（建议下一阶段）

**目标**：不改变 Profile/多实例架构即可消除已复现的高优缺陷，让恢复、持久 Cookie、弹窗、Tab/Ref 语义真实可用；为 R3-B/C 提供稳定基础。
**非目标**：不做多 Profile/多实例/Headed/Profile UI/新工具/新数据库表/第二套权限或 Agent Loop。
**依赖**：无（可基于当前本地 main）；不等待产品决策。
**Owner/模块**：
- Chat 激活恢复：`products/codeleveler/leveler-app`（`capability_activations`/session authority）+ `domains/coding/leveler-agent`（`CapabilityDisclosure`）；必要 Storage 兼容迁移由 `leveler-storage`/`leveler-engine` Owner。
- Cookie flush/弹窗：`capabilities/leveler-browser/src/{cdp,session}.rs`（及 `js/snapshot.js`）。
- Server 投影：`products/codeleveler/leveler-server/src/http/mod.rs`（复 App 可用事实）。
- 文案：`capabilities/leveler-browser/src/{types,webdriver}.rs`（如提前）。
**契约变化**：
- Session 持久化扩展（Chat capability activation；遵循现有 migration/兼容规则，旧行可读、备份、回滚说明）。
- 工具结果/错误：失败 snapshot 语义（成功后才提交或错误声明旧 refs 失效）；取消/派发阶段未知语义可先最小文案或放 R3-D（见下）。
- 无工具名/动作枚举变化；无 Browser API 破坏（内部进程等待/弹窗处理内部化）。
**TDD Red → Green**：
1. 激活恢复：写 Engine/App 级测试：新进程 `for_session` 读取持久 session activation，`exposed(browser)` 在 available/permitted 下为 true；权限/可用性收窄时不暴露；Goal 行为不变。Red 现有 map 空/暴露 false。
2. Cookie flush：`BrowserProcess` shutdown 测试/真实 CFT：Browser.close 后等待退出完成，cookie SQLite 保留；模拟 flush 慢（测试可控）不提前 SIGKILL；失败/取消仍回收。Red 当前立即 SIGKILL/E01 丢失。
3. window.open/autoAttach：真实 CFT 测试（opt-in acceptance）：click window.open 后 act 返回成功、snapshot 正常、新 tab 可列出/归属正确；`target=_blank` 保持。Red 当前 15s 超时。
4. adopt 归属：确定性 CDP/session 测试 + E09 真实场景：B 延迟 popup 不被 A 收养；A 自己的 popup 归属 A；未知 target 不任意归属。
5. 失败 snapshot：E09 场景：失败不使旧 ref 失效（或明确错误），成功 snapshot 后旧 ref RefStale；per-tab 串行。
6. Server capabilities：开放候选默认配置下 `/v1/capabilities` available 与 App 一致；无候选 false+reason。
**真实验收**：E06/E06c 同 Session 新进程 resume 实际工具调用完成任务（loaded 904，无 False Completion）；P07 重复登录/关闭/重启 Cookie 保留 N 次；E09b window.open 转绿；E09 I-14/I-15 转绿；真实 Provider P01/P03/P04/P06 回归；R1/R2 测试（browser/acceptance/工具面/权限/Server）通过。
**必要负向对照**：权限变窄/候选被移除时 `for_session` 不能暴露；恢复不自动重放未知动作；window.open 修复不得移除安全 metadata 拦截/观测能力；失败 snapshot 不能静默让旧 ref 指向新页面；Server 无候选不能报 available。
**数据兼容**：只新增 Session 激活持久字段/表（若需要），旧 session 无记录=未激活（默认行为）；不迁移/不删除 Profile；无工具 breaking。
**回滚**：旧二进制忽略新增激活记录（如 schema 迁移需按现有迁移约束备份/回滚说明）；浏览器修复可独立 revert；Server 投影纯修正；无 Profile 数据改动。
**完成条件**：上述 acceptance 与确定性门禁 PASS；高优缺陷全部关闭或明确剩余（如 window.open 跨平台未测标注）；独立提交/本地 main 集成/清理完成。
**独立集成**：可从 main 创建 `browser/r3-b0-*` 独立 worktree；可按修复拆多个小提交/独立验收后合入 main；不要求一次大 PR。

**额外可选提前项**：R3A-I-12 产品文案清理（低风险、便于 MuxLayer/测试）；R3A-I-09 的最小“不删活跃端口文件”可在 B0 做只读保护（完整锁留 C）。

---

## R3-B：Session Ownership & Isolation

**目标**：实现 BrowserSession/ BrowserInstance 显式身份与租约；默认每 Agent Session（含子 Agent 独立 scope）使用临时 Profile + 独立 BrowserInstance；持久 Profile 同 Profile 同实例独占（锁基础）；关闭/取消/崩溃局部影响；修复 P05b 父子共享、E09 跨 Session popup 归属（B0 已修部分）。
**非目标**：不实现 Desktop Profile 配置 UI/命名管理/Headed 模式（R3-C）；不实现完整崩溃孤儿守卫/未知结果深度语义（R3-D）；不新增常驻服务/新 crate/第二套调度。
**依赖**：R3-B0（否则语义/进程/弹窗基础仍坏）。
**Owner/模块**：`capabilities/leveler-browser/src/session.rs`（BrowserInstance/BrowserSession/租约、active tabs per BrowserSession、epoch、关闭接口）、`cdp.rs`（每实例/回调）、`leveler-app`（组合创建/管理协调、会话结束 hook、子 Agent 身份传递）、`leveler-agent`（child scope 派生/激活隔离）、`leveler-tools`（scope 派生/默认环境）、可能 `leveler-project` Layout ephemeral 根。
**契约变化**：
- BrowserSessionId 由 AgentSession/ChildAgent 身份派生（子独立）；父子不共享 active/tabs/租约。
- 新增多实例生命周期/租约概念（进程内协调 + 文件锁基础）；Host shutdown 关闭全部自有实例；会话结束释放临时资源。
- 取消/关闭不影响其他 Session/Instance；默认临时 Profile 目录位置（Host 派生，0700，owner marker）——可先内置策略无 UI。
- 工具/结果默认环境自动（零配置）；模型面接口尽量不变（无新参数，先默认系统临时环境）；工具结果/对外可加环境标签但脱敏。
**TDD Red → Green**：
- 两并行 Session/子 Agent：各自独立 tab/ref/active；P05b 父 tab 不被子覆盖；并发 snapshot/act 无互踩；父子 capability 激活不导致子共享父 session 状态。
- 两 Session 同 Profile 请求：租约拒绝第二个（结构化 Conflict/Busy，非裸 Chrome 错误）；独立实例并行。
- Session 结束/取消：只释放自身租约/实例；其他 Session 操作继续；临时目录按规则清理。
- 崩溃/断线：实例 Lost 只影响所属 Session（epoch 使旧 refs 失效）。
- 并发 per-tab 操作串行化/所有权校验。
**真实验收**：真实 CFT：两个/E 多个 Session 并行浏览器任务（不同 Profile）互不影响；父子 P05b 修复；同 Profile 冲突 Busy；取消/关闭/崩溃局部影响；0 残留；真实 Provider 样本（父子浏览器任务、两个独立任务并行）行为正确。
**负向对照**：不得默认共享进程/cookies；不得自动删除其他任务 Profile/锁；不得静默关闭他人浏览器；不得父子共用 active；不得回退 Tab/Ref 机制或新增模型工具。
**数据兼容**：legacy 项目 Profile 保留不动；新临时目录独立；旧 Session/DB 不破坏；子 scope 仅新执行生效。
**回滚**：可 revert 多实例管理器回单 Live（缺陷会回来）；临时目录清理规则自包含；不迁移持久数据。
**完成条件**：并发/隔离/所有权验收全过；R1/R2 回归保持；P01/P03 单 Session 跨轮仍保留 tab/能力（不破坏连续性）。
**独立集成**：从最新 main 建独立 branch/worktree，验收后合入 main；前阶段 B0 祖先校验。

---

## R3-C：Profile & Browser Modes

**目标**：实现持久命名 Profile 配置/稳定 ID/固定数据根/锁/权限/family 绑定/升级降级/渠道规则；四种组合（临时/持久 × Headless/Headed，CDP 支持）；Headed 手动登录→关闭→Agent 复用；Profile 管理 Desktop（现有 Agent 浏览器设置内）+ CLI 最小命令；模型 environment token（三工具保持）；legacy 兼容策略；Server capabilities 一致（若 B0 未做）；Safari 明确 Unsupported。
**非目标**：不建 Cookie/Token DB、不自动复制/迁移真实 Profile、不接管用户日常浏览器、不做云浏览器/扩展、不新增 Profile 管理模型工具、不改 FullAccess 语义、不实现多租户 Server。
**依赖**：R3-B（多实例/租约）；用户决策（默认临时/legacy 处理、是否允许 Headed 授权策略）；R3-B0 flush 修复。
**Owner/模块**：`leveler-app`（Profile store 独立 `browser/profiles.toml`、Profile Authority、锁/权限/降级/legacy 识别/授权列表）、`leveler-project`/Host 根目录、`leveler-browser`（LaunchOptions headless/headed、profile dir/ID 校验/优雅启动、capabilities 门控）、`leveler-cli`（`browser profiles ...`、`browser list/rescan/test` 复用）、`leveler-cli/desktop_browser.rs` + `desktop/src/{main.cjs,preload.cjs,renderer.mjs}`（设置内环境区块）、`leveler-tools`（`environment` 可选参数、描述/结果、Busy/Unsupported 错误）、`leveler-server`（无远程管理；capabilities 共享事实）。
**契约变化**：
- 新 Profile 配置/元数据（独立文件，`deny_unknown_fields` 避免破坏旧 GlobalConfig）；稳定 ID/显示名/kind/binding/mode；持久数据根 `<LEVELER_HOME>/browser/profiles/<id>/`，ephemeral 根 `<state>/browser/ephemeral/...`。
- 工具 `browser_tab` 可选 `environment`（Host token），描述事实更新；仍 3 工具；schema token 预算 ≤ +100（总 ~1000 内）；无管理工具。
- 启动模式选择（Host/Profile/授权）；模式切换需重启明确结果；Safari headless/profile 不支持。
- Desktop 设置页新增环境区块（不新增导航）；CLI profile 子命令；Server 不暴露管理端点。
- legacy 默认/提示行为按用户决策实现；不改 `[browser].default/custom` 语义。
**TDD Red → Green**：
- Profile store：创建/改名/绑定/冲突/校验/独立配置写入/原子并发；ID/路径/symlink/权限/删除守卫 fixture 测试（复用本轮 fixture 断言）。
- 锁/占用：跨进程 flock Busy、崩溃释放、不删 Chrome lock/他人 port file；同 Profile 第二 Session/进程拒绝。
- 降级/渠道/产品绑定：同产品升级可开、降级拒绝、跨渠道/跨产品拒绝共享。
- 四组合：临时/持久 × Headless/Headed 真实 CFT（含 E02 场景、修复 flush 后重复 N 次 Cookie/LS/IDB 保留）；页面不恢复；模式切换需关闭/重启与占用冲突。
- Headed 手动登录流程：打开真实窗口→合成登录→关闭→检测退出→空闲→Agent 任务复用 Profile 数据（Headless/Headed）。
- 工具环境 token：只接受 Host 授权、拒绝路径/未知/未授权；单环境不注入列表；schema 断言仍 3 工具/预算。
- UI 行为：加载/空/错误/占用/禁用/删除确认/旧版提示/长文本/键盘；真实 Electron 手动或脚本验收。
- CLI profile 命令输出/退出码（Busy/未确认）。
**真实验收**：真实 CFT：四组合；Headless↔Headed 同 Profile；手动登录→关闭→后续任务；多 Profile 并行；同 Profile 冲突；删除/保留区分；legacy 升级/回滚 fixture 与（安全前提下）旧版验证；真实 Provider 零配置、Profile 授权使用/多环境选择、登录态复用（本地合成站）；Safari Headless Unsupported 负向。
**必要负向对照**：跨产品共用目录必须拒绝；未授权 environment token 拒绝且不泄露其他环境；路径/ID/名称注入拒绝；删除占用中 Profile 拒绝且不部分删；启动失败不删数据；Headed 无桌面明确失败不降级；模型按关键词/域名切 Profile 不成立（无该机制）。
**数据兼容**：legacy 原位保留；新配置/数据独立；升级提示/显式启用按决策；回滚旧版继续 legacy；不改 GlobalConfig 结构；卸载不删。
**回滚**：新 Profile 目录/配置旧版忽略；legacy 未变；新工具参数可选可 revert 工具/UI 层；锁/flock 无持久 schema。
**完成条件**：4 组合与 Profile 生命周期全部真实/UI/CLI 验收；工具面/权限回归；文档（USAGE/SECURITY/ARCHITECTURE 必要同步）完成；缺口（Safari 实机/Windows/Linux）明确标注不冒充。
**独立集成**：独立 branch/worktree 基于最新 main（含 B0/B），验收后合入；真实 Desktop/Provider 证据保留。

---

## R3-D：Continuity & Recovery

**目标**：完成端到端恢复与未知副作用保护：浏览器 Lost/epoch/孤儿清理守卫（平台可行范围）；故障后各入口（CLI/TUI/Desktop/Server）恢复语义一致；工具结果阶段/未知语义；Server 单租户声明与必要隔离；Desktop 窗口关闭/空闲策略按用户决策；不自动重放。
**非目标**：不建网页业务事务系统/通用幂等键；不自动重连旧 CDP；不自动重建旧页面/Refs；不做多租户集群/分布式调度；不实现真实 Safari/Windows/Linux 新平台支持（只做可行守卫测试/明确限制）。
**依赖**：R3-B/C（多实例/Profile/环境）；B0 已修基础；用户决策（Full 张力/Desktop 空闲策略/Server 单租户确认）。
**Owner/模块**：`leveler-browser`（Lost 状态、epoch、结果阶段/错误分类、进程守卫接口）、`leveler-tools`（ToolOutput 结果语义）、`leveler-agent`/Runtime（既有恢复/取消结算对接，不新增循环）、`leveler-app`/`leveler-cli`/`leveler-server`（生命周期/错误投影）、`leveler-execution` 或平台守卫复用评估、docs（SERVER_MODE/USAGE/SECURITY）。
**契约变化**：工具结果/错误新增机械阶段字段或明确文本（not_sent / outcome_unknown）；Browser Lost/busy/orphan 结构化错误；Server 文档/能力声明单租户；Desktop 生命周期策略；无新工具/业务事务。
**TDD Red → Green**：
- E07/E08/P04 场景工具结果明确 unknown/not_sent；恢复不重放；E08 重复点击是模型自主而非 Harness 自动重放。
- 实例崩溃/Lost：只影响所属 Session；旧 refs/tabs epoch 全失效（含跨实例同 tab 号）；其他实例正常；新使用重建实例。
- 孤儿/锁：可守卫平台宿主 SIGKILL 后进程组回收或明确 blocked；不可守卫平台明确限制不假宣称；Profile 锁释放；不删 Chrome 锁/数据。
- Server：capabilities/文档单租户；多 home 进程隔离验证；若实现授权隔离则跨 token 不共享 cookie。
- Desktop：窗口关闭/重开/空闲策略按决策；状态 Disconnected/Live 真实。
- Host/Runtime 恢复：未终态前台 Browser 调用 unknown，不 replay，现有恢复测试不回归。
**真实验收**：真实 CFT kill/断线/用户关闭窗口/取消/恢复全链路；真实 Provider P04/P06 + 副作用页面（E08 本地 slow POST）；Desktop 真实关闭窗口；Server drain/restart；0 残留；时间/PID 真实观测。
**必要负向对照**：断线不等价未执行；取消后不自动重放；不把模型文本当业务确认；不隐式删除 Profile/锁；不把 UI 关闭等价 Session 结束或反之；Full/Auto/Restricted 权限不回归。
**数据兼容**：Profile 数据不动；epoch/结果语义仅内存/工具输出；Server 行为以文档/能力声明；无数据库迁移（除非既有恢复字段需扩展按规则）。
**回滚**：各入口错误/恢复语义可独立回退；不破坏 Profile/实例 API；未知结果更保守（不重放）不会自动丢已确认事实。
**完成条件**：受影响入口与平台验收/缺口记录；无自动重放、无假 Live、无假成功；P0/高缺陷闭环；文档同步。
**独立集成**：独立 branch/worktree；分阶段真实验收后合入 main。

---

## R3-E：Final Integration & Validation

**目标**：统一候选（最新本地 main + 全部 R3 阶段成果）、在干净提交树构建 release 验证二进制；完整真实验收：真实 CFT（含 Headed/多 Profile/持久登录/多 Agent/取消恢复/崩溃/性能）、真实 Provider、真实 Desktop/CLI/TUI、Server Mode 边界；文档与本地 main 集成/清理。不 push/tag/release/替换安装版（除非要求）。
**非目标**：不新增架构/大功能；不把未验证的 Windows/Linux/Safari 宣称为 PASS；不做与本次无关的全量 Release Benchmark（除非标准 gate 要求/项目规则）。
**依赖**：B0/B/C/D 完成且缺陷处理明确。
**Owner/模块**：全仓受影响层 + 文档/evidence；流程复用现有 worktree/提交/集成/清理规则。
**TDD/验收**：不新增功能 Red；运行确定性门禁（fmt/check/clippy/受影响测试/arch，遵循验证策略），真实浏览器验收、Provider 样本复跑（至少 E06/P01/P03/P04/P07 加新 Profile/Headed 样本）、性能复测（按需）、平台/版本矩阵记录缺口；负向对照重跑（跨产品共享拒绝、未授权环境、未知结果不重放、无桌面 headed、ProfileBusy、删除守卫）。
**兼容/回滚**：验证 legacy 升级/回滚路径 fixture/旧版本只读检查；文档记录默认行为变化/回滚步骤；清理只删自有临时/测试资源，不动安装版/用户数据/并行 worktree。
**完成条件与门禁**：最终状态门禁表（R3_IMPLEMENTATION_COMPLETE/VALIDATION/INTEGRATED/CLEANUP/INSTALLATION_UNCHANGED/OVERALL_RELEASE_READINESS）如实；R3 实现已完成但 release 仍按范围 NOT_READY（除非用户要求 RC）。
**独立集成**：统一候选提交后 fast-forward/安全合并本地 main，核验祖先与并行成果，文档显式提交（docs/dev 相关白名单），清理本轮 worktree/branch/临时进程/Profile；记录最终 HEAD/tree/二进制/证据。

## 下一阶段具体实施（建议批准起点）

**批准后立即开始 R3-B0**（不与 Profile 大重构绑定），拆为可独立验收的小改动：
1. **Session capability activation continuity**（R3A-I-03）：TDD 锁定 Chat session 激活跨进程恢复；R3-B0 首项，真实 E06 复验。
2. **优雅 Browser shutdown / Cookie flush**（R3A-I-01）：等待退出有界上限后再发信号；真实 CFT 重复 N 次 Cookie 保留。
3. **CDP popup 修复与 opener 归属**（R3A-I-02/I-04）：修 `window.open` autoAttach 冻结；`adopt_new_tabs` 只认 opener/本动作创建；E09/E09b 真实 CFT 回归。
4. **失败 snapshot 提交语义 + per-tab 串行**（R3A-I-05）；**Server capabilities 共享事实**（R3A-I-07）；可选 **中性文案**（R3A-I-12）。
以上完成并集成后，再进入 R3-B（多实例/父子隔离/临时 Profile），随后等待用户对默认 Profile/legacy/Full/Desktop 策略确认启动 R3-C/D。

## 本轮不提前实施

不创建 R3 生产代码分支实现、不新增 crate/trait/框架、不改正式 Browser/Profile/UI/Server 行为、不迁移/删除任何用户数据、不替换安装版；本文件只定义路线与验收。