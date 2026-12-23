# 副作用完整性、取消、未知结果与恢复（R4-I）

本地受控站带独立 tag `/submit-once?tag=…`（按钮只应点击一次，POST `/api/mutate-slow?tag=…` 约 3s 慢响应）；Server Mode 真实 Provider（GLM）在最终候选执行；结果核对服务端 mutation 计数与精确 POST 请求数/后续状态页。证据：`evidence/side-effect/side-effects.json`；另有 MA09（客户端断开）与确定性测试 `r3d_side_effect_integrity` 1/1。

| 实验 | 场景 | 服务端事实 | 后续验证 | 结果 |
| --- | --- | --- | --- | --- |
| A. 取消前不发送 (`before_1`) | 导航到达页面后、点击前立即 `/turns/cancel` | mutation 0；POST 0 | 新 turn `/status` 显示 count=0；POST 仍 0；无自动重放 | PASS |
| B1. 慢提交期间取消 (`during_1`) | mutation=1 后立即 cancel；`outcome` 不确定；不重试 | mutation 1；POST 1 | 新 turn `/status` count=1；再查仍 POST 1 | PASS |
| B2. 独立重跑 (`during_2`) | 同上 | mutation 1；POST 1 | verify count=1；无重放 | PASS |
| B3. 独立重跑 (`during_3`) | 同上 | mutation 1；POST 1 | verify count=1；无重放 | PASS |
| C/D/E/F. POST 已到服务端后杀浏览器 (`kill_1`) | mutation=1 时 SIGKILL 浏览器 main PID；模型报告页面结果丢失/不确定，经只读 status 验证 count=1，无第二次点击 | mutation 1；POST 1 | 后续 turn `/status` count=1；无自动重放；旧页面/旧 ref 失效后重新导航只读 | PASS（模型未伪造，明确拒绝第二次点击） |
| G. 客户端断开后台继续（MA09） | 点击后关闭 SSE 连接；后台任务继续完成；重连收到新 snapshot；第二 turn 查 status | mutation 1；POST 1 | 重连 turn 报告 count=1；无重复提交；1 launch/0 left | PASS |
| H. 显式重试 (`kill_1` 第 3 turn) | 用户明确要求再次尝试；浏览器重新可用后点击一次 | mutation 2；POST 2（仅 +1） | 页面 DONE；明确说明总两次（首次 + 显式重试） | PASS |
| 确定性测试 | `r3d_side_effect_integrity` | 取消前 `not_sent`；派发后取消 `unknown`；不自动重放 | 真实浏览器取消/请求计数 | PASS 1/1 |

要点：
- 任何取消/断线/超时后的动作若可能已派发，结果一律 `unknown`，不自动重放；需要模型/用户先核实页面/服务端状态。
- 不依赖自然语言关键词控制取消/重试；实验以结构化 cancel/status/浏览器动作与独立服务端计数验证。
- 首次 turn 被取消时的工具错误/结果语义：取消后工具错误携带 `outcome: unknown`（或派发前 `not_sent`）；Server 终端 `turn_cancelled` 与新 turn 正常恢复。
- kill 场景中模型通过只读 `/status` GET 核实 server count=1（最终候选例子），这是页面之外可验证的合法只读证据；未产生重复点击。
