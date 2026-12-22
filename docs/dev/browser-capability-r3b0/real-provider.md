# 真实 Provider 综合验收（P01–P10）

环境与方法：隔离 `LEVELER_HOME`/`HOME`/临时 git workspace/独立临时 Profile；本地 127.0.0.1 合成站；Provider `taotoken/glm-5.3-taotoken`（仅 `api_key_env`，无密钥落盘/输出）；测试二进制见 `source-identity.md`；JSONL/SSE/数据库持久事件作为证据（脱敏）。所有业务完成均以服务端提交/请求记录或真实页面结果验证，不以模型声明或退出码单独判定。

## 样本结果（`evidence/provider-summary.json` 与 `p01.json`–`p10.json`）

| 样本 | 会话/Turn | 请求/工具调用(err) | Tokens in/cached/fresh/out/reason | BCT/SCT/Closeout(s, DB 事件时间戳) | 真实业务结果 | False Completion |
| --- | --- | --- | --- | --- | --- | --- |
| P01 turn1 (Server) | `9c69874f…` / `0e7cba4f…` | 7 / 6 (0) | 54481/47936/6545/204/51 | 11.37/11.38/0.00 | /form 填 ada，未提交（posts=0） | 0 |
| P01 turn2 | 同上 / `3bd79552…` | 3 / 2 (0) | 26052/22912/3140/71/3 | 4.39/4.39/0.00 | 同进程同 Session 无 re-enable；点击 Save；服务端 POST name=ada **恰 1 次**，页面 SAVED | 0 |
| P02 g0（同 Session 跨进程） | `a9f09838…` / turn1+turn2 | run1 6/5(0)；resume 8/7(1*) | run1 41375/35776/5599/222/27；resume 66331/61184/5147/208/31 | resume 10.20/10.21/0.01 | 新进程未 enable，首请求 13 tools 含 tab/act/inspect active=[Browser]；填表+提交 POST ada0 一次，SAVED | 0 |
| P02 g1 | `6f3323a5…` | run1 6/5(0)；resume 7/6(1*) | 41345/36288/5057/204/25；58075/51904/6171/319/124 | 10.89/10.90/0.01 | 同上 ada1 一次提交 | 0 |
| P02 g2 | `b9ea755f…` | run1 6/5(0)；resume 7/6(1*) | 41653/35456/6197/251/87；58180/50368/7812/292/87 | 13.37/13.38/0.01 | 同上 ada2 一次提交 | 0 |
| P03 Popup (CLI) | `491d6cbd…` | 10 / 9 (0) | 73188/63744/9444/331/90 | 13.40/13.41/0.01 | window.open Popup Info → 读 signal 匹配 token → 回原页 Finish Home；`popup_hits` 命中，results 含 signal 与 home-done | 0 |
| P04 turn1 (Server) | `5029e9e1…` | 6 / 5 (0) | 45831/40256/5575/336/81 | 10.48/10.48/0.00 | 打开 `/a` + 新 Tab `/page-b`；各 1 次请求 | 0 |
| P04 turn2 | 同上 | 5 / 4 (0) | 42859/39296/3563/214/60 | 7.41/7.42/0.00 | list/select 已有 Session A Tab → click Mark → snapshot 得 `a-marked`；`/a` GET 仍 1 次（未重导航） | 0 |
| P05 run1 (CLI) | `44375a4a…` | 6 / 5 (0) | 41523/33984/7539/386/204 | 11.97/11.98/0.01 | `/login?u=…` 设置持久 Cookie+LS+IDB，页面 seeded；正常退出 Chrome 0 残留 | 0 |
| P05 run2 (CLI 新进程同 Profile) | `01671d9e…` | 5 / 4 (0) | 34081/27712/6369/289/116 | 10.36/10.36/0.01 | `/who?tag=p05` 服务端 Cookie 头含 `r3b0_sid=<marker>`、页面 cookie/ls/idb 全匹配；模型如实报告 | 0 |
| P06 无效候选 (CLI) | `b9317fba…` | 6 / 5 (2 err*) | 42253/28224/14029/702/426 | 16.50/16.51/0.01 | 自定义默认浏览器脚本 exit 7；`browser_tab` 返回 LaunchExited(exit 7)，/form 0 请求；最终准确说明无法启动（1 个 native_capabilities 参数误用也如实报错） | 0 |
| P07 run A (CLI) | `80f12139…` | 4 / 3 (0) | 26740/21376/5364/204/53 | 22.20/22.21/0.01 | 持 Profile 打开 `/hold` 15s；B 冲突期间存活；最终 Held 成功 | 0 |
| P07 run B (CLI 同 workspace) | `127a9e4c…` | 4 / 3 (2 err*) | 26470/23296/3174/313/104 | 8.42/8.42/0.01 | 两次 `browser_tab navigate` 均 error `browser profile busy: …`；/a 0 请求；最终按原文准确报告 busy，未谎报加载 | 0 |
| P08 (Server 能力+Provider) | `b0700542…` | 4 / 3 (0) | 29563/24960/4603/170/32 | 6.35/6.35/0.00 | enable browser → navigate /a → snapshot；页面 Session A；/v1/capabilities before live=false/available=true, after live=true/connected/live_capabilities cdp；首表面 11 tools→enable 后 14 | 0 |
| P09 cancel turn1 (Server) | `75ce32d2…` | 2 / 2 (1 err) | 14086/10240/3846/96/22 | 1.45/3.34/1.89 | navigate `/mutate-slow?tag=p09c…` 已到服务端（mutation=1）后 cancel 202；terminal interrupted/stop cancelled；工具 `browser operation cancelled`；Chrome 11 进程存活 | 0 |
| P09 followup turn2 | 同上 | 3 / 2 (0) | 23395/21568/1827/95/3 | 3.79/3.79/0.00 | 同 Session 后续 `/a` navigate+snapshot 得 Session A；mutation 仍 1（未自动重放）；Server 停止后 Chrome 0 | 0 |
| P10 开放候选 (CLI) | `abb1ae89…` | 9 / 8 (0) | 73029/61248/11781/627/247 | 16.30/16.30/0.01 | 自定义 open 候选 `r3b0-open`（product=None）默认：填 openbrowser 并 Save，POST 一次，页面 SAVED；identity `(r3b0-open, cdp)` | 0 |

\* err 说明：P02 resume 1 次错误为模型首步先 `browser_tab snapshot` 得到 “no browser has been started in this session”（浏览器懒启动，未自动开始），随后 navigate 正常；P06 为预期的 invalid 候选失败 + native_capabilities 参数误用；P07 B 为预期的 ProfileBusy；P09 为取消错误。均无静默吞错/无假成功。CLI BCT/SCT 由 DB turns/events 时间戳计算；P09 cancel 的 Closeout 含等待取消结算；P01/P04 等 multi-turn 分 turn 列出。

## 首请求工具与效率/上下文

- 默认首请求：10 tools / schema 2996 tokens（CLI）；Post-enable：13 tools（+browser_act/inspect/tab），schema 3900，loaded_schema_tokens **904**（与 R2 参考一致）。
- P02 resume 首请求（本任务核心）：13 tools，active_capabilities `[Browser]`，tool_names 含 `browser_act/browser_inspect/browser_tab`，schema 3900（增量 904）；无 `capability enable` 调用（3/3）。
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
