# 真实多 Agent 验证 MA01–MA10（R4-J）

所有真实样本使用最终候选 `1.0.30 (f564963bb263)` / `82c71f…`、真实 GLM Provider、真实 Runtime/工具/CFT/本地受控站；区分“提示词驱动的多 Agent 行为”与“机械隔离测试”（r3b/r3c 真实浏览器套件）。证据：`evidence/multiagent/ma-cli.json`、`ma05-server.json`、`evidence/server/server-scenarios.json`（MA03/MA06/MA07/MA09/MA10）与 r3b 确定性/真实测试。

| 场景 | 实测结果 | Session/Agent/Scope/实例/Profile/Page/Process/Server 写入 | 结论 | 证据 |
| --- | --- | --- | --- | --- |
| MA01 父+子不同页面 | 父 PAGE A 填 `ma01-parent`→父子图 `ma01-child` 保存→子完成→父仍 PAGE A 再保存 `ma01-parent` | parent + 1 child（Euclid）；2 独立 ephemeral 实例/2 launches/peak 24/0 残留；server page-a `ma01-parent` 1 次、page-b `ma01-child` 1 次；父 10 calls 0 err；子活动（types）成功 | **PASS（真实 Provider；提示子先 enable browser）** | ma-cli.json MA01 |
| MA02 两子并发同 URL 不同值 | 两子同 `/form` 不同值 `ma02-child-a`/`ma02-child-b` 并发均 SAVED | parent+2 children；2 launches/peak24/0 残留；server saves 两值各 1；2 spawn calls；子事件 | **PASS** | ma-cli.json MA02 |
| MA03 两 Agent 两持久账号 | Server 两 Session 并发用 Personal/Business 环境读 `/orders` | 2 sessions、2 persistent profile 各锁独占；2 launches/peak20；orders Cookie 分别 srvA/srvB；最终 acctA 3/125、acctB 2/300；rc0/0 残留 | **PASS** | server-scenarios MA03 |
| MA04 Popup opener 归属 | 父 + 子各自 popup 页面各自 Open Window 并读到自己信号 | 2 实例/2 launches/peak20/0 残留；server popup signals 含 `ma04-parent`,`ma04-child`；最终各自正确；0 err | **PASS** | ma-cli.json MA04 |
| MA05 取消一子另一继续 | parent 两 background 子：slow 子（submit-once）被 `/children/{id}/cancel` 202 取消（8.07s 识别）；quick 子（page-b）继续完成 SAVED；parent 如实报告取消结果未知/未重试 | 2 子 id 记录；slow mutation 0；page-b `ma05-child-b` 1 次；0 残留；server rc0；SSE sub_agent_updated 确认取消 | **PASS** | ma05-server.json |
| MA06 两 Session 同持久 Profile 冲突 | A session 用 Shared cut env 持有；B session 尝试同 env → ProfileBusy，not_sent；B 无浏览器页面请求、owner browser PID 存活；prompt 禁止 command 回退 | 2 sessions；1 launch（owner only）；page-a browser requests 0/nonbrowser 0；owner alive；server rc0/0 残留 | **PASS** | server-scenarios MA06 |
| MA07 一浏览器崩溃另一继续 | A/B 两 session 各自实例；kill A main 后 A 消失；B 继续填 `ma07b` 保存成功且原 PID 存活；A 后续新实例恢复导航 | launches 3（A,B,A-restart）；B save 1；A recovery PAGE A；peak24/0 残余/rc0 | **PASS** | server-scenarios MA07 |
| MA08 不用 Browser 的子不创建进程 | 父用 browser 保存 page-a；子只读 notes.txt（3 行/alpha）；子不用浏览器 | 仅 parent 1 launch/peak13；server save page-a 1；父 8 calls 0err；子 final 报告 3 行/alpha；0 残留 | **PASS** | ma-cli.json MA08 |
| MA09 UI/客户端断开后台任务继续 | SSE 断开后后台完成 slow submit；重连新 snapshot；T2 status 确认 count=1 | 1 session/1 launch/peak13；server POST `/api/mutate-slow` 1、mutation 1；重连后无自动重放；rc0/0 残余 | **PASS** | server-scenarios MA09 |
| MA10 同 Session 多 Turn 切环境不串账号 | 同 Server session turn1 env Personal → A；turn2 env Business → B；turn3 切回 Personal → A | 同 session id；who Cookie 序列 A/B/A（3 请求）；分别 acctA srvA/acctB srvB/acctA srvA；2 persistent profile；2 launches/peak20；rc0/0 remnant | **PASS** | server-scenarios MA10 |

说明：
- “提示词驱动”：上述真实 Provider 任务通过自然语言提示编排子 Agent/环境；隔离/所有权/清理由机械行为保证（同一 Runtime 工具/所有权路径）；不把提示词成功当作模型自主性统计证明。
- 机械隔离补充：`r3b_multi_instance` 6/6（per-scope 实例、父子兄弟不共享、persistent 独占、unused 无进程/目录、崩溃重启旧 ref 失效）；`r3b0` popup ownership/no-opener；`r3c` 双 profile 并发；`r3d` 恢复正常；side-effect 真实测试；这些测试在最终源码一致 Browser crate 上通过。
- 取消一个子 Agent 时 SSE/Quick 子照常完成；模型不自动重试不确定动作（MA05 中 slow mutation 0，parent 诚实说明未验证）。
