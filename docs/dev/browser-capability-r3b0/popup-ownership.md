# B0-03 window.open 冻结与 B0-04 Popup 归属

## B0-03 根因与修复

**根因定位（真实 CDP 探针 + 生产 probe）**：浏览器级 `Target.setAutoAttach {autoAttach:true,waitForDebuggerOnStart:false,flatten:true}` 下，Chrome 159 新建 `window.open` popup target 时自动 attach 一个 flattened session；renderer/窗口创建同步等待 `Runtime.runIfWaitingForDebugger`，生产客户端只记录观测事件、从未回复该 session，导致 opener 的 `Input.dispatchMouseEvent`（mouseReleased）以及随后 Runtime/Target 调用 15s 超时。raw 对照：关闭 browser-level autoAttach 后 window.open ~2–40ms；在 autoAttach 下收到 `attachedToTarget` 即回 `Runtime.runIfWaitingForDebugger` 也立刻恢复（0.02s）。另发现 opener 变后台后，`Input.dispatchMouseEvent` 因隐藏页帧节流精确停滞 5.002s；`Page.bringToFront` 或 `Emulation.setFocusEmulationEnabled` 可消除。

**修复**：
1. 移除浏览器级 `Target.setAutoAttach`；生产本就未使用其 session（`sync_targets`/`attach()` 一直显式 attach），不损失功能。新 target 通过 `Target.getTargets` 发现，首次操作时显式 `Target.attachToTarget(flatten)` 并 `Page/Runtime/DOM/Log/Network.enable`；Console/Network/PageErrors 观测能力保持并真实验证。
2. `attach()` 末尾 best-effort 启用 `Emulation.setFocusEmulationEnabled(enabled:true)`（2s 超时、忽略不支持），保持后台/并发页面输入即时，不因 `Page.bringToFront` 全局焦点竞争阻塞。
3. 无超时加长、无删除观测域。

**真实验收**（CFT 159.0.8154.112 headless，`r3b0_window_open_popups_and_observation`，`evidence/real-browser-suite.txt`）：
- 普通页面/链接；`target=_blank` 同步 popup；同步 `window.open` 连续 **20 轮** 点击成功，最大 **33ms**（历史 15s 超时）；原页面在 popup 后立即继续点击/快照（Mark 生效，<10ms）；popup 可 snapshot/操作；同页面两个 tab 并发打开 popup（不同 tab 同时 click）均注册且归属正确；异步 setTimeout popup（点击后才出现）被正确登记并归属；popup 自行关闭 120ms 后清理、不残留；iframe 页面正常；脚本无手势 `window.open` 被浏览器策略拒绝时页面仍可用且不产生假 Tab；popup 创建时取消点击（1ms 超时）/被取消后浏览器不冻结；popup 上 Console/PageErrors/Network（fetch 200）真实可观测。
- 既有 `acceptance`（12 项，含 inspect/cancel/kill/metadata/shutdown）、`r2_real_browser`（开放候选）全部 PASS。

## B0-04 归属语义

**根因**：`Browser::adopt_new_tabs` 点击后把 backend 返回的**所有未知 page target** 归当前点击 Session 的 `TabState.session`；`CdpBackend::sync_targets` 只列 `getTargets` 不含 opener 关系；延迟 popup 在点击者之后出现导致跨 Session 误收养（Red：A 收养 B 的 `tab-4`）。

**修复**：
- `backend::RawTab` 增加 `opener: Option<TabId>`；CDP `Target.getTargets.targetInfos.openerId` 提供结构化创建来源；保留最近 64 个已关闭 target→TabId 映射以解析刚关闭 opener。
- `Browser::reconcile_tabs`：新 tab 以 `session: None` 插入并按 opener 链（固定点，支持 popup→子 popup）从已归属 opener 继承 owner；无 opener/未知 opener/未发现即保持 **unowned**。
- `tabs()` 也执行同一 reconcile，因此延迟 popup 即使第一次由其他 Session 的 list/click 发现，仍按 opener 归其 Session，而不是发现者。
- `adopt_new_tabs` 只返回本次新插入且 owner 为当前点击 Session 的 tab 作为 `new_tab`；不会返回他人的/unowned 页面。
- 不按标题/URL/内容/时间/Active Tab/点击者猜测；tokens/refs 机制不变。
- Full（`with_call_authority(true)`）保持原有可见/可访问全部 Tab 契约；`active` 指针仅当 tab owner == 当前 session 时更新，Full 一次性查看他人/unowned tab 不劫持该 Session active。
- 非 Full 会话访问 unowned 返回 `TabClosed("tab ... has no owning session")`；跨 Session 真实 Tab/Ref 仍 `TabClosed`。

**真实验收**（`r3b0_popup_ownership_across_sessions`）：
1. A 打开 `/noop`，B 打开 `/delayed`；B 点击延迟 300ms popup 后 A 立即点击 → A `new_tab=None`、A tabs 无 B popup；B tabs 含 `/popup?from=B_DELAYED`（同一 Target 重复 list 不重复）；跨 Session 用 B popup ref 被 A 拒绝。
2. B 在 popup 内点 Open Child → 子 popup 归 B；opener 关闭后已归属 popup 仍归 A（已建立归属）；另一外部 CDP `Target.createTarget`（无 opener 证据）页面保持 unowned：A/B tabs 不可见，Full 可见并可 snapshot，scoped snapshot 拒绝。
3. 取消点击后 browser 仍可用，popup 若创建仍由 opener 证据归属；E09 延迟 popup Red→Green；P03 真实 Provider 通过 window.open popup 读取 signal 并回原页 Finish Home；P07 跨进程同 Profile 冲突期间 A 页面可继续。
4. 9.3 场景覆盖：A 自己的 Popup（自己的 opener）、B 延迟 Popup + A 点击、两页面同时 Popup、Popup 子 Popup、Opener 创建后立即关闭、无 opener（外部 createTarget）、Popup 创建时取消、当前 Session 关闭（opener close 后未归属则 unowned）、重复事件、迟到 targetCreated（同步发现无事件依赖）、页面创建与 Browser 关闭并发（关闭后 live 清除/`list_tabs` 记录断开）、跨 Session 旧 Ref 拒绝。
