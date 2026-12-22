# 网页副作用与未知结果（专项 K）

> 结论先行：浏览器动作是真实的业务副作用（提交表单、保存、删除、发消息、改设置），且当前工具结果不能证明业务生效。当前最危险的三点是：(1) `browser_act click` 返回只证明 CDP 输入已派发，不等待异步页面业务响应；E08 中服务端已收到 POST，但即时 snapshot 显示 `idle`，browser 断线后新实例重试同一按钮产生第二次 POST（1→2）；(2) 取消/超时/断线返回通用 `browser operation cancelled`/`disconnected`，没有明确“动作可能已执行/结果未知”；E07 超时取消的 navigate 命中了会变更状态的 `/mutate-slow`（服务端记录 mutation）；P04 真实 Provider 取消后同样在服务端留下 mutation，工具结果仅 `browser operation cancelled`，下一轮还能继续用浏览器；(3) 生产没有自动重放，但模型可能因工具文案误导而重试，Runtime 恢复路径必须保留未知语义。目标不建立通用网页业务事务系统；复用既有 Runtime 真实工具结果/执行身份/恢复事实，在工具结果与恢复中诚实投影“未发送 / 可能已发送 / 结果未知 / 已观察确认”，并禁止恢复自动重发非幂等动作。

## 1. 逐状态定义与当前可观测事实

| 状态 | 定义 | 当前可观测依据 | 应对 |
| --- | --- | --- | --- |
| 未发送（not sent） | 校验失败/未授权/参数错/工具取消发生在协议派发之前/浏览器尚未启动等 | 工具在 `Browser` 调用前返回错误；`Unavailable/TabClosed/RefStale/Denied`（own/ref/gate 在协议调用前）；取消在发送前 | 可安全重试（但仍由模型/用户决定，不自动重放）；工具错误可明确“未发送” |
| 可能已发送（possibly sent） | 已向 CDP/页面派发动作但尚未取得可证明业务结果的响应；取消/超时/实例断线发生在派发之后；页面异步请求 pending | click/fill/type/press/select 已派发后返回（click 本身成功只证明输入派发）；`browser_inspect network` 可看到 pending 请求（E08：`[("POST", None, None)]`）；服务端记录存在（需外部/本地服务端事实） | 不得宣称成功/未执行；表示为 outcome unknown；需要重新观察页面/网络/外部事实，不自动重试可能非幂等动作 |
| 已执行（executed） | 动作已在页面/服务端产生效果（例如表单提交，服务端已记录 POST，DOM 出现确认） | 服务端记录 + DOM 变化（E08 posts=1；P01 turn2 服务端 `name=ada` + 页面 `SAVED name=ada`） | 属于执行事实；不再因后续无关变化重放；展示证据来源 |
| 页面结果已确认（confirmed） | Agent 明确观察到业务结果（成功/失败/错误页/拒绝） | 页面 snapshot/inspect 实际显示确认文案或错误；网络状态码；用户确认 | 模型才能声称完成；工具层不代模型做业务语义判断 |
| 结果未知（unknown） | 无法确定动作是否已被页面/远端执行；常见于断线、超时、取消后、宿主崩溃、响应丢失 | 服务端/页面证据缺失；E07 mutation=1 while tool timed out；E08 mid snapshot `idle`；P04 mutation 记录；OpenAI/HTTP 无幂等保证 | Runtime 保留 unknown；不自动重放；恢复需外部核验/重新观察；不把断线等价于未执行 |

## 2. 当前缺陷（已复现）

| 观察 | 证据 | 根因 |
| --- | --- | --- |
| click 成功 ≠ 业务成功；即时 snapshot 仍 `idle`，无 pending 提示 | E08_PROD：`click_ok=true`、`posts_after_click=1`、`mid_snapshot_has_submitted=false`、`snapshot_text=... "idle"`；`inspect network` 有 `("POST", None, None)` | `CdpBackend::act` click 只做 Input 事件/adopt，返回后页面异步 fetch 未完成；工具只输出 tab/url/title，不输出 pending/unknown 语义 |
| 断线后重试可重复非幂等操作 | E08：“断开后 posts=1；新 Browser 重试 click 后 posts=2”（posts_after_retry=2） | 新实例无旧页面事实；模型若把断线当未执行/重做任务会重提交；Profile 页面已无旧状态 |
| 超时/取消不区分是否已派发 | E07：`tokio::time::timeout` 取消 `navigate /mutate-slow`，工具层 future 返回；服务端 mutation=1；浏览器仍 Live；B 实例正常 | 工具层 `select!` 只返回取消；`Browser` 不接取消 token；无派发阶段记录；错误文案未说明 effect unknown |
| 真实 Provider 取消 | P04：cancel 后 `tool_call_completed ok=false preview="browser operation cancelled"`；服务端 mutation p04_cancel 已记录；浏览器进程 1→1；后续 /a 成功 | 同上；取消动作可能已执行但 UI/模型只看到 cancelled |
| 恢复不自动重放（当前正确） | Runtime 无自动重试 browser tools；P04 后续新任务仅执行用户新指令；E06 恢复不重放 | 需保持并加测试；不能因新架构引入自动 replay |
| 无业务事务系统（合理边界） | 当前无网页事务日志/幂等键/自动确认；不要求建立通用系统 | 不能把浏览器动作等同于事务；只用可观察事实 |

## 3. 设计原则与最小方案（复用 Runtime，不建网页事务系统）

1. **阶段事实（派发边界）**：Browser/Tool 只在“是否已向协议/浏览器派发 effectful 动作”这一机械边界上分类：
   - 在 `check_ref`/`own`/capability/参数等校验失败或取消发生在派发前 → `not_sent`。
   - `act` 的 click/fill/type/press/select，或 `navigate`/`reload` 等已进入 CDP/WebDriver 发送/派发后遇到 cancel/timeout/disconnect/未知 → `unknown`（明确：动作可能已执行；不得声称未执行）。
   - 只读观察类（snapshot/inspect/screenshot/list_tabs）取消/失败可标注 observation unknown，但不涉及业务副作用。
   这不需要 Browser 拥有业务事务；只是工具结果的机械字段/文案，可复用现有 `ToolOutput` metadata/错误分类，不改变 permission/authority。
2. **取消语义**：`browser_tab/act` 工具在 `tokio::select!` 取消后返回的信息必须区分阶段：派发前 `cancelled before dispatch (no page action was sent)`；派发后 `cancelled after dispatch: outcome unknown (a page action may have been sent)`。若无法判定派发边界（例如 future 已进入 Browser 但未记录），保守按 unknown 处理（fail-closed，不假称未发送）。Runtime 取消 token 仅表达意图，按实际结果结算（AGENTS 原则）。
3. **断线/超时语义**：`BrowserError::Disconnected`/`Timeout` 对 effectful 调用在工具结果中标记 `outcome: unknown`，不自动重试；若浏览器仍可重建，恢复只重建实例，不重放动作。模型在下一轮可先 `browser_tab snapshot`/`browser_inspect network` 观察页面/请求是否已完成，再决定是否新操作（模型自主决定，Harness 给事实）。
4. **不把 click 成功当提交确认**：保留 click 工具快速返回（不等待任意网络，避免 30s 卡住/通用等待语义）；在工具描述/结果与模型上下文明确 `browser_act` 只表示动作已派发/页面可能变化，业务结果需 `snapshot`/`inspect` 观察。可选的 Host-known 事实：`browser_inspect network` 已能列出 pending/failed/status（E08 证据）；不新增通用 `wait_for_submit` 或业务事务状态。
5. **恢复/续跑**：Runtime 已中断/崩溃恢复事实（interrupted/unknown）不因 Browser 重建而自动重放；恢复提示只给“浏览器会话已重建；旧页面不可用；Profile 保留”，不自动执行上次点击/导航（get 类型目标导航可由模型决定，但不可由 Harness 自动重放）。
6. **用户手动操作改变页面**：Browser 只能观察当前 DOM/网络；不假设页面未变；旧 refs 的 DOM 校验可能失败→RefStale；无自动修复/猜测元素。
7. **不伪造证据**：仅服务端/页面/网络实际事实能确认执行；不通过模型自然语言或“成功状态”证明提交完成；业务完成判断仍属模型/领域，Harness 提供真实观察。

## 4. 验收（R3-D，含负向）

- 取消/超时场景（本地 `/mutate-slow` 生产 probe E07 模型）：工具结果明确 `outcome unknown`，不自动重试；服务端记录可被测试读取验证实际执行；对比派发前取消返回 `not_sent`。
- E08 场景：click 后断线，工具结果不宣称提交成功/失败；重连/重建后无自动重放；模型若选择重新点击会形成第二次提交——需测试确认这不是 Harness 自动重放，且工具告警/检索文档明确风险（可提供 pending network 观察）。
- P04 真实 Provider 取消：不再只有“browser operation cancelled”歧义文案；下一轮新任务正常；不会自动重放 mutation。
- Runtime 恢复：Host 崩溃后未结算的前台浏览器调用投影 unknown，不自动执行；现有 Runtime 中断/恢复测试保持通过。
- 负向：不得因“断线”断言动作未执行；不得因模型文本/工具 success 状态断言业务提交成功；不得引入通用网页事务系统/幂等键假成功。