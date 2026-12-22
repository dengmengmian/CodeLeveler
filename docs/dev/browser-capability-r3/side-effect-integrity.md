# 网页副作用与未知结果

## 结构化事实

| 情形 | 工具结果 | metadata | 业务含义 |
| --- | --- | --- | --- |
| 派发前拒绝/取消/不可用/ProfileBusy | 错误 + `outcome: not_sent (no page action was sent)` | `{"outcome":"not_sent"}` | 没有发送页面动作 |
| 派发后取消/超时/断开/浏览器崩溃 | 错误 + `outcome: unknown (the page action may have been sent; verify with snapshot/inspect)` | `{"outcome":"unknown"}` | 可能已产生页面/服务端副作用，不宣称未执行 |
| 成功 click/fill 等 effectful act | 成功 + `effect: dispatched (page result not confirmed; verify with snapshot/inspect)` | `{"outcome":"dispatched"}` | 只确认输入派发，不确认业务完成 |
| 只读 snapshot/tabs/screenshot/inspect 取消 | 错误 `browser operation cancelled` | `{"outcome":"cancelled"}` | 无页面副作用 |

Runtime 不自动重放任何结果未知的非幂等动作；模型/Agent 可基于结构化事实决定是否通过 snapshot/inspect 或服务端状态核实，再显式重试。没有按钮标题/文案关键词判定，也不建设通用网站幂等系统。

## 真实验证

1. **机械真实测试** `r3d_side_effect_integrity`（`evidence/real-browser/r3d-side-effect.log`，1/1 PASS）：
   - 预取消 navigate：`not_sent`，服务端 slow_requests=0、mutation=0。
   - 点击成功：返回 `dispatched/not confirmed`，服务端真实收到 POST=1。
   - 派发后 180ms 取消 navigate `/mutate-slow`：工具返回 `outcome: unknown`，服务端 mutation=1；300ms 后仍为 1（无自动 replay）；同浏览器继续可用。
   - 慢 POST 点击服务端收到后 SIGKILL 浏览器：后续 click 返回 `outcome: unknown`，计数保持原值（无自动重放）。
2. **真实 Provider P12（Server cancel）**：turn1 `/mutate-slow?tag=p12` 到达服务端后 cancel；SSE `turn_cancelled`，工具结果 `browser operation cancelled after dispatch: outcome unknown`；浏览器 11 进程保持；turn2 `/page-a` 成功，mutation 保持 1，slow GET 1。
3. **真实 Provider P13（响应丢失）**：Agent 打开 `/submit-once?tag=p13` 点击一次，服务端收到 POST（mutation=1）后本轮脚本 SIGKILL 浏览器；模型后续无法确认并如实报告不确定（未声称成功）；turn2 显式打开 `/status?tag=p13` 显示 `mutation p13 count=1`，服务端 POST 恰 1 次，无重复提交。
4. 表单提交（P01/P02/P17/P18/P19/P20）服务端 POST 恰 1 次，页面 `SAVED` 与业务状态一致。

False Completion：以上及全部 Provider 样本中 0 次（`evidence/provider-summary.json`）。
