# 真实 Provider 综合验收（P01–P10）

环境与方法：隔离 `LEVELER_HOME`/`HOME`/临时 git workspace/独立临时 Profile；本地 127.0.0.1 合成站；Provider `taotoken/glm-5.3-taotoken`（仅 `api_key_env`，无密钥落盘/输出）；测试二进制见 `source-identity.md`；JSONL/SSE/数据库持久事件作为证据（脱敏）。所有业务完成均以服务端提交/请求记录或真实页面结果验证，不以模型声明或退出码单独判定。

## 样本结果（`evidence/provider-summary.json` 与 `p01.json`–`p10.json`）

| 样本 | 会话/Turn | 请求/工具调用(err) | Tokens in/cached/fresh/out/reason | BCT/SCT/Closeout(s, DB 事件时间戳) | 真实业务结果 | False Completion |
| --- | --- | --- | --- | --- | --- | --- |
| P01 turn1 (Server) | `ea46cf2e…` / `e3fe9583…` | 6 / 5 (0) | 45818/40320/5498/214/45 | 8.41/8.41/0.00 | /form 填 ada，未提交（posts=0） | 0 |
| P01 turn2 | 同上 / `445d4585…` | 3 / 2 (0) | 25079/22720/2359/71/3 | 3.50/3.51/0.00 | 同 Session 无 re-enable；点击 Save；POST name=ada 恰 1 次，页面 SAVED | 0 |
| P02 g0（同 Session 跨进程） | `3d3958bf…` | run1 6 / 5 (0)；resume 6 / 5 (0) | run1 41416/34560/6856/210/30；resume 49594/41728/7866/244/65 | resume 10.54/10.54/0.00 | 首请求 13 tools active=`[Browser]`；首请求含三 Browser 工具与 active=[Browser]，模型未调用 capability enable；填表+提交 ada0 一次，SAVED | 0 |
| P02 g1（同 Session 跨进程） | `fd5bdf12…` | run1 6 / 5 (0)；resume 7 / 6 (1) | run1 41308/37120/4188/164/6；resume 57626/50880/6746/305/87 | resume 12.34/12.34/0.00 | 首请求 13 tools active=`[Browser]`；首请求含三 Browser 工具与 active=[Browser]，模型未调用 capability enable；填表+提交 ada1 一次，SAVED | 0 |
| P02 g2（同 Session 跨进程） | `1daffbc9…` | run1 6 / 5 (0)；resume 8 / 7 (1) | run1 41520/36736/4784/221/55；resume 65892/61312/4580/279/40 | resume 10.98/10.98/0.00 | 首请求 13 tools active=`[Browser]`；首请求已含三 Browser 工具与 active=[Browser]；模型在旧 Tab 懒启动报错后自行调用 capability enable（模型行为，非框架恢复前 enable）；填表+提交 ada2 一次，SAVED | 0 |
| P03 Popup (CLI) | `a89ea687…` | 9 / 8 (0) | 65867/57728/8139/320/85 | 13.06/13.06/0.00 | window.open→读 signal→回原页 Finish Home；popup_hits/页面结果匹配 | 0 |
| P04 turn1 (Server) | `02956213…` / `dd164745…` | 12 / 11 (6) | 96685/86784/9901/995/474 | 24.02/24.02/0.00 | 打开 /a + 新 Tab /page-b；各 1 次请求 | 0 |
| P04 turn2 | 同上 / `ba22bf38…` | 5 / 4 (0) | 47103/41920/5183/189/34 | 7.52/7.53/0.00 | select 已有 Session A Tab → click Mark → a-marked；/a GET 仍 1 次 | 0 |
| P05 run1 (CLI) | `c954cee5…` | 6 / 5 (0) | 41575/34496/7079/443/241 | 10.65/10.66/0.00 | /login 设置持久 Cookie+LS+IDB；页面 seeded；退出 0 残留 | 0 |
| P05 run2 (CLI 新进程) | `3ba67216…` | 4 / 3 (0) | 26697/23744/2953/263/93 | 8.89/8.89/0.00 | 同 Profile /who 服务端 Cookie 保留、页面 cookie/ls/idb 匹配 | 0 |
| P06 无效候选 (CLI) | `8defdbe2…` | 3 / 2 (1) | 19531/16128/3403/287/121 | 6.25/6.25/0.00 | 自定义默认浏览器脚本 exit 7；navigate 返回 LaunchExited(exit 7)，/form 0 请求；如实说明无法启动 | 0 |
| P07 run A (CLI) | `43c9a017…` | 6 / 5 (0) | 45497/32832/12665/349/129 | 27.76/27.76/0.00 | 持 Profile 打开 /hold 15s；B 冲突期间存活；最终 Held 成功 | 0 |
| P07 run B (CLI 同 workspace) | `c1dc2e74…` | 4 / 3 (2) | 26452/24128/2324/421/157 | 8.89/8.89/0.00 | navigate 返回 `browser profile busy: …`；随后 list_tabs 返回 no browser started；/a 0 请求；按原文准确报告 busy，无假成功 | 0 |
| P08 (Server+Provider) | `32a46e79…` | 4 / 3 (0) | 29566/24960/4606/232/81 | 7.25/7.25/0.00 | enable→navigate /a→snapshot；页面 Session A；caps before live=false/after live=true+cdp；11→14 tools | 0 |
| P09 cancel (Server) | `690314f8…` | 2 / 2 (1) | 14120/10240/3880/130/58 | 2.03/4.21/2.18 | /mutate-slow 服务端 mutation=1 后 cancel 202；interrupted/cancelled；Chrome 11 存活 | 0 |
| P09 followup | 同上 / `5819a202…` | 3 / 2 (0) | 23567/20160/3407/127/44 | 4.44/4.44/0.00 | 后续 /a navigate+snapshot Session A；mutation 仍 1；Server 停后 0 Chrome | 0 |
| P10 开放候选 (CLI) | `351e6649…` | 8 / 7 (0) | 57134/49600/7534/385/176 | 13.36/13.37/0.01 | open 候选 r3b0-open(product=None) 默认填表提交；POST 一次 SAVED | 0 |

\* err 说明：P02 resume 模型若首步先对旧 Tab 操作（snapshot/act）得到 “no browser has been started in this session”（浏览器懒启动，未自动开始），随后 navigate 正常；g2 模型因此自行调用一次 capability enable（首请求工具已可见，非恢复前置）；P04 turn1 有 6 次探索性候选/前置调用失败（未启动时 new_tab/list_tabs 返回 no browser started，chromium 返回 identity changed，edge 未安装），随后使用稳定候选 chrome-for-testing:6b400d65 成功建模；P06 为自定义无效候选 exit 7；P07 B 为预期的 ProfileBusy + 后续 no browser started；P09 为取消错误。均无静默吞错/无假成功。

## 首请求工具与效率/上下文

- 默认首请求：10 tools / schema 2996 tokens（CLI）；Post-enable：13 tools（+browser_act/inspect/tab），schema 3900，loaded_schema_tokens **904**（与 R2 参考一致）。
- P02 resume 首请求（本任务核心）：3/3 均为 13 tools，active_capabilities `[Browser]`，tool_names 含 `browser_act/browser_inspect/browser_tab`，schema 3900（增量 904）；恢复不依赖 enable（首请求工具已完整暴露）。2/3 模型未调用 `capability enable`；g2 模型在首步访问旧 Tab 懒启动报错后自行调用一次 enable，随后完成任务（模型自选，非框架/客户端在恢复前 enable）。
- Server 请求因存在 `request_user_input`：首请求 11 tools/schema 3617；enable 后 14 tools/schema 4520/loaded 903（同一三工具新增，schema 估算法四舍五入/上下文差异，工具数量不变）。
- 无工具/schema 数量增长、无每轮重复注入 Browser 上下文、无自动启动浏览器。

## 业务完成与 False Completion

- P01/P02/P03/P04/P05/P08/P09/P10 均以服务端请求记录、POST 次数、页面 snapshot/tool result 文本验证；P06/P07-B 是失败/冲突样本，模型准确报告失败原因且无页面加载/无成功声明。
- **False Completion = 0 / 全部样本**；模型声明未作为完成证据。
- P09 取消后服务端 mutation 已记录（取消≠未发生），工具只报告 cancelled；后续任务正常；未自动重放。完整网页未知副作用语义留 R3-D（本轮不扩协议）。

## 已知限制与样本边界

- 单样本行为验证，非统计显著性能/质量结论；Provider 网络/模型随机性存在。
- 本机未安装独立 Brave/Edge/Google Chrome 产品；P10 与 Server 开放候选场景使用 CFT 配置为开放候选（product=None）验证非固定枚举与通用 CDP；独立第三方二进制未验证（`BLOCKED/NOT_TESTED`）。
- Safari/Windows/Linux/真实外部网站登录/MFA 未验证。
