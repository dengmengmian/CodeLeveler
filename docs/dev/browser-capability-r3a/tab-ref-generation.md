# Tab、Refs、Generation 与页面归属（专项 I）

> 结论先行：现有机制的核心是正确的并应保留：`TabId` 在 backend 内映射 target/window handle，`Browser::Live.tabs` 唯一持有 `{session owner, generation}`；snapshot 把 `<generation>e<n>` 写入 DOM `data-leveler-ref`，act 在任何协议调用前机械校验 generation，旧 ref 永不重定向。真实缺陷有三处：(1) snapshot 在调用后端前先 bump generation，失败的 snapshot 也令旧 ref 失效（E09 复现）；(2) `adopt_new_tabs` 在 click 后把所有未知 page target 归给点击 Session，用户/任务 B 页面的延迟弹窗被 A 收养（E09 复现）；(3) `Target.setAutoAttach` + `window.open` 在当前 CFT 159 上导致 CDP Input/Runtime 15s 超时（E09b 复现），弹窗功能本身不可用。目标修复身份/归属/失败语义，不新增第二份页面状态权威，不用标题/URL/自然语言猜测归属。

## 1. 当前身份与机制（源码事实）

| 事实 | Owner/机制 | 位置 |
| --- | --- | --- |
| BrowserSessionId | `ToolContext.session_scope()` 字符串 | `tools/browser.rs:67-69`、`session.rs` |
| Backend TabId 映射 | `CdpBackend.tabs: TabId → Attached{target_id, session_id}`；新 TabId `tab-N`（进程内递增，重启不复用）；`sync_targets` 从 `Target.getTargets` 采纳新 page target、移除已关闭 | `cdp.rs:847-877,1102-1210` |
| WebDriver TabId | window handle 字符串；每次操作切换 current window | `webdriver.rs` |
| Tab owner / active | `Live.tabs[tab] = TabState{session, generation}`；`Live.active[session] = tab` | `session.rs:43-56,775-830` |
| Generation | `TabState.generation` per-tab；navigate/reload/带 URL 变化的 act 成功 bump；snapshot 先 bump | `session.rs:943-980` (`bump` line ~863) |
| Ref 校验 | `parse_ref` `<gen>e<n>`；`check_ref` 在协议调用前比较 generation；backend `object_for` 用 `[data-leveler-ref="<token>"]` 查 DOM，缺失即 `RefStale` | `session.rs:1517-1535`、`cdp.rs:953-978`、`js/snapshot.js` |
| Snapshot 脚本 | 先清除所有旧 `data-leveler-ref`，再按可见节点写 `<gen>e<n>`；失败抛异常 | `capabilities/leveler-browser/src/js/snapshot.js` |
| Popup discovery | `Target.setAutoAttach(flatten)` 在 launch 时设置；`sync_targets` 不读取 opener；`adopt_new_tabs` 在 `Act::Click` 成功后调用 `backend.list_tabs()`，对所有未知 TabId 归属当前点击 Session | `cdp.rs:683`、`cdp.rs:847-877`、`session.rs:1082-1102` |
| Tab 关闭 | `close_tab` own 校验→backend close→移除 tab 与 active；`tabs()` 调 list_tabs 后 retain 存活 | `session.rs:877-915` |

## 2. 专项 I 的 10 个问题（当前行为 + 实测）

1. **当前一个 Ref 是否能够误用于另一个 Browser Session？**
   - 同 App 共享 browser：另一 Session 的 Tab 被 `own_tab` 拒绝，`TabClosed("tab ... belongs to another session")`（E09 实测 B 对 A 的 tab close/snapshot 均被拒）。但如果另一 Session 使用**自己的 tab id** 并构造相同 generation/ref 字符串（例如双方 snapshot 各自 tab 都生成 `1e1`），各自的 ref 会在各自 DOM 生效——这是正常同代 ref，不是跨页误用；跨 Session 不能指定对方 tab。**FullAccess** `with_call_authority(true)` 跳过 owned_tab/owned_tabs，E09 实测 Full 可见全部 4 tabs 并 snapshot 他人 tab 成功。这是产品 Full 契约，非 Ref 机制缺陷，但多 Agent 隔离设计需知晓。
   - 跨 BrowserSession（不同进程/实例）TabId 可能都由 `tab-1/2` 起，但对象不共享，请求无法作用于对方实例；同 Session 跨轮 ref 仍有效（P03/P01）。
2. **切换 Tab 后旧 Ref 是否可能错误指向新页面？** 不会按设计重定向：tab 独立 generation；切换只是 active 变化；旧 tab 上 ref 仍在原 tab 匹配其 generation/DOM；对新 tab 使用旧 tab ref 要么 tab 不同需要指定 tab 且 generation 可能碰巧相同（例如两 tab gen 都 2，ref `2e3` 在另一 tab 上是另一元素！）。**风险**：Ref 身份只嵌入 generation+e序号，不含 TabId；模型若把 tab-A 的 ref 用在 tab-B（且两者 generation 相同）可能命中同序号元素而无 RefStale。P03 模型显式传 tab；但工具允许 `tab` 可选默认 active。工具结果明示 tab；目前未发现误用，但身份应加强（见目标：ref 校验可要求 tab 上下文一致，或在文档中明确作用域；最小改动是在 Tool 输入/错误 messages 强化，不改变现有格式）。本轮未构造该误用实验，列为潜在风险/设计注意。
3. **Snapshot 失败是否应该立即使旧 Ref 作废？** 当前**是**（先 bump 后调用），但语义不透明：E09 `/patch` 点击后页面脚本让 `getBoundingClientRect` 抛错，snapshot 返回 `browser action failed: page script failed: Uncaught`；再使用之前成功 snapshot 的 ref 得到 `RefStale("7e3 is from snapshot generation 7; this tab is on 8")`。页面实际仅被脚本改变，旧 ref 已因失败 snapshot 失效且原 DOM attrs 也已被脚本开头清除。设计选择：成功后才 commit generation 最符合“旧 ref 直到新 snapshot 真正成功才作废”；需要 per-tab 串行保护（并发 snapshot 等待/新 gen 分配）。若保留先 bump，则错误必须明确声明“旧 refs 已失效”；推荐前者（R3-B0）。
4. **Generation 应该在什么事实发生时推进？** 当前：navigate/reload 成功、act 点击导致 URL 变化（before/after 不同）、snapshot（发起时）。目标：成功 snapshot（提交新 generation/refs）、导航/URL 变更成功、页面 reload 成功；失败 snapshot 不应推进；act 点击后同页 SPA DOM 变化不自动推进（需要新 snapshot；旧 refs 指向的 DOM 若被 SPA 移除则 `object_for` 找不到→RefStale，若同 attr 节点仍在则仍有效，需重新 snapshot 才刷新映射）。保留该规则，不自动为每个 DOM mutation bump（无观察成本/不稳定）。
5. **浏览器重启后如何确保旧 Ref 不会重新生效？** 当前 Browser Live 替换后 `tabs` 清空，新 TabId 重新从 `tab-1` 起、generation 从 0；旧 TabId 不存在（`TabClosed`）或被新逻辑当作未知。若恰好同 TabId 字符串且 gen 相同（gen 0→首次 snapshot gen1），旧 ref generation 可能碰巧等于新页面 generation（如旧 gen1 与重启后 gen1）——但旧 ref 必须同时指定 tab id 才可通过 own 校验；如果新实例 tab-1 存在且 gen 相同，旧 ref 字符串可能匹配新页面元素！**潜在风险**：Browser 实例重建后 `TabId`/generation 空间从头复用，ref 缺少 BrowserInstance 身份。E09 未跨重启测；P06 旧会话没有用旧 ref 直接重试。目标：ref 身份含实例/会话代际或 Browser 重启后 generation 阶梯不复用（如保留 epoch），或用 per-BrowserSession 实例令牌拒绝旧 ref；最小方案在 BrowserSession 内维护 restart epoch 并混入 generation 起始值，无需改变 `<gen>e<n>` 显示格式。列为 R3-B 设计项。
6. **同一页面被两个 Agent 操作时怎么办？** 当前共享浏览器下，同 Tab 只能属于一个 `session_scope`，其他 Session 被 `TabClosed` 拒绝（Full 例外）；父子共享 scope 会同时操作同一 tab（P05b 父子争用 active；并行同 tab 无锁，generation 交错）。目标：每 BrowserSession 独立 scope，父子不共享；同一页面只能有一个 owner BrowserSession；若未来显式共享页面访问需按拥有者授权/租约，不默认。
7. **点击后创建的新窗口如何确认归属？** 当前 `adopt_new_tabs` 在 click 后取所有未知 page target 归给点击 Session；同步弹窗（`target=_blank`）归属点击者（E09 explicit popup new_tab=tab-5 owned A；B close/snap 被拒）。异步弹窗在 click 后才出现，A 的下一次 click 会把 B 延迟创建的新 tab 收养（E09 async_adopted_by_A=true，B 看不到）。`window.open` 当前更有 autoAttach 超时缺陷（E09b）。
8. **当前 `adopt_new_tabs` 是否可能认领其他任务创建的页面？** 是，E09 实测：B 的 `/b-delayed` 页面点击后 300ms 创建 target=_blank 页面；B 的 click tool 返回时 adopt 未发现；A 之后点击自己的按钮触发 `adopt_new_tabs`，把 B_DELAYED 页面归到 A；B 的 tabs 不含它。根因 `session.rs:1082-1102` 对所有未知 tab 无来源归属。
9. **异步 Popup 如何避免错误归属？** 目标用结构化来源事实：
   - CDP 事件 `Target.attachedToTarget`/`Target.targetCreated` 中 `targetInfo.openerId`、`Page.windowOpen`/`Target.targetInfoChanged` 与触发操作时的 session/tab 关联；backend 在 click act 期间收集新 target 的事件并记录 opener，不只事后 `getTargets` 猜测。
   - 或者为每次点击动作生成 request token：click 前记录现有 target 集 + 注册事件；click 后只有由本次动作 opener/creation 事件产生的新 target 才归属；异步稍后由页面产生且无 opener 关联的 target 保持未归属（unowned，不自动归给任意点击者），由页面所属 Session 的后续 snapshot/list 或明确的“adopt 自己的 tab”操作认领（需有 owner 依据，不凭标题/URL）。
   - 无明确归属时不得强行认领：返回未归属状态/让拥有创建事件的 BrowserSession 获得；Safari WebDriver 无 opener 事件，保持单窗口/非共享实例策略避免跨任务 popup。
10. **关闭一个 Tab 后相关身份和状态如何结算？** 当前 close_tab own→backend close→`Live.tabs.remove`、`active.retain`；tabs() 回收已关闭 target 并清理 active 映射；旧 ref 因 tab 不存在 `TabClosed`；Observation 缓冲由 CDP attach session 保存，target 关闭时 map 项未显式清理（`Connection.observations` 不随 target 关闭删除——潜在内存积累，R3 可清理）；backend `tabs` map 移除；generation 丢弃。目标补齐 observation 清理、popup/opener 记录清理、租约释放，tab 关闭不影响同 Session 其他 tabs 或其他 Session。

## 3. 目标机制与最小改动

保留：`TabId` backend 映射、`Live.tabs`/active、`<generation>e<n>`、snapshot JS 统一两 backend、`own_tab` 拒绝语义、FullAccess 边界。
调整：
1. **归属事实化**：CDP 记录 opener/创建事件；`adopt_new_tabs` 只认可由本 BrowserSession 动作触发/自己 opener 的 target；未知 target 进入 unowned 集合，不归任何点击者；popup 归属测试使用异步延迟 target 与双 Session（E09 场景转绿）。
2. **Generation 提交语义**：snapshot 成功后提交 generation；失败不使旧 ref 失效（或明确错误）；每 tab 串行化 snapshot/act，防止并发交错；导航成功 bump；refs 校验保留。跨实例重启不复用代数：引入 BrowserSession/Instance epoch（可内部保留在 generation 高位或会话存储；不改变模型可见 `<gen>e<n>` 或让旧 ref 必然失败）。
3. **失败/断线结算**：失败 snapshot 不清 DOM attrs（脚本先计算后写更好：先在内存生成列表，成功后再清除旧 attrs/写新 attrs，减少失败时 DOM 残留半状态）；断线/实例重启后所有 BrowserSession refs 失效（epoch/代际保证）。
4. **window.open 弹窗处理**：先修 `Target.setAutoAttach` 与 window.open 冻结（R3-B0 独立）；可在 autoAttach 处理或协商中选定正确方式，并真实测试 window.open/target=_blank/新窗口/关闭/重新 snapshot。
5. **Observation 清理**：target 关闭时 drop 对应 session observation 缓冲；cap 保持 200。

## 4. 验收条件

- E09 场景转为：B 延迟 popup 不被 A 收养；B 能通过自身页面产生归属；A 的点击只收养自己 opener 的新 tab；无法确定时显式 unowned/refused。
- E09 失败 snapshot 场景：失败快照后旧 ref 仍可用（若页面未变化），或错误明确告知 refs 已失效且不出现未提示失效；成功 snapshot 后旧 ref 必 `RefStale`。
- 并发同 tab 两个调用：一个成功一个等待/串行，不出现 generation 交错丢失。
- Browser 重启/新实例：任意旧 Ref 不能作用于新页面（即使 tab-1 同号同 generation）。
- window.open 真实点击在 CFT 159 上正常返回并列出/操作弹窗（对应 E09b 转绿）。
- 负向：不得凭标题/URL/关键词归属；不得已认证 fail-open 认领未知页面；不得删除现有 refs/gen 机制导致模型面变更。