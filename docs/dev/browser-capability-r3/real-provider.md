# 真实 Provider 综合验收（P01–P20 + R38）

环境与方法：Provider `taotoken/glm-5.3-taotoken`（`api_key_env=TAOTOKEN_API_KEY`，不打印/不落盘凭据；配置模板与 R3-B0 相同，reasoning_effort=max）；隔离 `LEVELER_HOME`/`HOME`/workspace/config；本地 127.0.0.1 合成站（表单/页面 A/B/C/登录/账户/popup/诊断/慢提交）；最终统一 release 二进制 `1.0.30 (4f190e137aca)` SHA-256 `a629b4da4b06765a731be59038174d8900827c151a441aafce3a43ef1b1396dc`。所有样本同一二进制；每样本 1 次行为验证，不作统计显著性结论；业务结果以服务端请求记录/状态为证据，不以模型声明或退出码单独判定。

证据：`evidence/provider/P01.json` … `P20.json`、`R38.json`（脱敏摘要：session id、工具调用/结果、usage、服务端请求、进程监控/清理）；聚合 `evidence/provider-summary.json`。

## 结果总表

| 样本 | 结论 | Session/Turn 摘要 | 工具调用（错误） | Tokens in/cached/fresh/out/reason | Wall / BCT / Closeout (s) | 真实业务结果 | False Completion |
| --- | --- | --- | --- | --- | --- | --- | --- |
| P01 零配置表单 | PASS | CLI 新 Session | 6 (0) | 49,897/40,960/8,937/194/22 | 12.282 / 9.596 / 2.686 | `/form` 填 ada 点击 Save；服务端 POST 1 次 `name=ada`；页面 SAVED；1 launch/0 残留 | 0 |
| P02 同 Session 两轮（Server） | PASS | 同 session 两 Turn | T1 5 (0), T2 3 (0) | T1 46,580/37,760/8,820/176/17；T2 34,857/31,424/3,433/159/62 | T1 9.511；T2 6.989 | T1 填 ada 未提交（saves=0）；T2 点击 Save；POST 1 次；1 实例/0 残留 | 0 |
| P03 两独立环境 | PASS | 1 Session 2 持久 Profile | 12 (1 契约摩擦) | 102,955/90,816/12,139/864/95 | 25.122 / 19.531 / 5.591 | env One `/page-a` alpha、env Two `/page-b` beta 各保存 1 次；2 实例/0 残留；一次把 environment 传给 browser_act 被严格 schema 拒绝后纠正 | 0 |
| P04 父 + 子 | PASS | parent + child Euclid | parent 10 (0), child 12 activity (0) | parent 93,735/80,832/12,903/695/97；child progress 243,643/217,408/26,235/5,987 | 45.289 / 41.480 / 3.809 | 子 `/page-b` childB 保存；父 `/page-a` 仍 PAGE A 后 parentA 保存；2 实例/0 残留 | 0 |
| P05 两子并发 | PASS | parent + Euclid/Newton（两子均 completed） | parent 4 (0), children 20 activity (0) | parent 41,813/34,688/7,125/1,169/430；children progress 304,834/275,840/28,994/4,161 | 30.642 / 19.158 / 11.484 | page-a childA、page-b childB 各 1 次；子活动交错且无覆盖；2 实例/0 残留 | 0 |
| P06 持久 Profile 登录 | PASS | CLI + env Personal | 3 (0) | 27,347/23,360/3,987/185/35 | 8.629 / 5.447 / 3.181 | `/login?account=acctA&marker=p06marker` 显示 acctA/p06marker；服务端收到 login；1 实例 | 0 |
| P07 新进程复用持久 Profile | PASS | 新 CLI 进程同 env | 3 (0) | 27,335/24,192/3,143/315/82 | 10.599 / 3.729 / 6.870 | `/who` 服务端 Cookie `r3_account=acctA`；页面 account=acctA、session 空、ls/idb=p07marker；无需重新登录 | 0 |
| P08 Headed 登录 → Headless | PASS | 2 新进程同 env | H 3 (0), HL 3 (0) | H 27,285/23,232/4,053/238/47；HL 27,226/24,128/3,098/192/23 | H 10.883 (7.735/3.148)；HL 7.806 (4.739/3.068) | 两次 main 命令：第一无 `--headless=new`（53799），更新 mode 后第二含 `--headless=new`（53984）；acctA + p08marker 保持；0 残留 | 0 |
| P09 两账号环境 | PASS | 同 Session Personal/Business | 11 (0) | 94,704/83,520/11,184/685/57 | 21.327 / 16.605 / 4.722 | 4 次 `/who` Cookie 序列 A/B/A/B 严格正确；页面 WHO 结果匹配；2 实例/0 残留 | 0 |
| P10 ProfileBusy | PASS | CLI manual headed 持锁 + 新 CLI Agent | 2 (1 预期) | 19,890/14,336/5,554/266/88 | 6.911 | 工具 `browser profile busy` + `outcome: not_sent`；服务端 `/page-a` 请求 0；已有 PID 54103 保持；SIGINT 关闭后 0 残留；模型如实报告 | 0 |
| P11 同 Session 跨进程恢复 | PASS | run1 + `--resume` run2 新进程 | run1 5 (0), run2 7 (1 旧 tab 懒启动) | run1 42,251/37,056/5,195/195/40；run2 68,856/61,824/7,032/341/78 | run1 10.303；run2 13.244 / 10.058 / 3.186 | run2 首工具 `browser_tab snapshot` 无 `capability enable`；旧 tab 懒启动报错后重新 `/form` fill+Save；POST 1 次 ada；0 残留 | 0 |
| P12 取消 + 后续消息（Server） | PASS | 同 Session 两 Turn | T1 2（取消），T2 2 (0) | T1 14,242/10,240/4,002/76/10；T2 23,959/18,432/5,527/148/34 | T1 6.543；T2 5.226 | T1 取消后 `turn_cancelled` + `outcome: unknown`，mutation=1，浏览器进程存活；T2 `/page-a` 正常，mutation 仍 1，slow GET=1，无重放 | 0 |
| P13 响应丢失/未知提交（Server） | PASS | 同 Session 两 Turn | T1 15（含断线），T2 2 (0) | T1 188,730/158,784/29,946/3,836/2,627；T2 76,351/56,384/19,967/164/37 | T1 73.686；T2 6.509 | T1 点击 Submit Once 后服务端收到 POST（mutation=1）并 SIGKILL 浏览器（PID 44568）；模型如实报告不确定（无成功声明）；T2 `/status?tag=p13` 显示 `count=1`，POST 仍 1 次 | 0 |
| P14 用户关闭浏览器后继续（Server） | PASS | 同 Session 两 Turn | T1 3 (0), T2 2 (0) | T1 30,027/23,808/6,219/108/11；T2 24,716/19,648/5,068/114/26 | T1 6.990；T2 4.709 | Turn1 `/page-a`；用户 SIGTERM 关闭（PID 已消失）；Turn2 自动新实例打开 `/page-b` 成功；2 launches/0 残留 | 0 |
| P15 多 Tab/Popup/Console/Network | PASS | CLI | 18 (0) | 162,619/146,112/16,507/1,507/347 | 35.894 | tab-one/tab-two/new_tab list；window.open → popup `signal=p15`；Mark Parent → PARENT-MARKED；inspect 返回 `R3_CONSOLE_p15`、`R3_PAGEERROR_p15`、网络 `/api/fail` 500；服务端请求齐全；1 launch/峰值 13 进程/0 残留 | 0 |
| P16 启动失败 | PASS | CLI 自定义 exit 7 wrapper | 3 (2 预期) | 27,034/22,528/4,506/582/264 | 13.170 | `browser failed to launch: broken-browser-exit7.sh ... exit 7` + `not_sent`；服务端 `/page-a` 0 次；模型准确报告无法启动；无假成功 | 0 |
| P17 Server 能力 + 重连连续 | PASS | 同 Session 两 Turn | T1 5 (0), T2 2 (0) | T1 46,626/39,040/7,586/201/23；T2 25,838/22,720/3,118/92/3 | T1 9.536；T2 4.255 | `/v1/capabilities` 前后均有 browser 事实；SSE 重连后 T2 点击保存；POST 1 次 ada；last_sequence=74；1 实例/0 残留 | 0 |
| P18 R2 开放/手动候选回归 | PASS | CLI 自定义 `r3-open-cft` | 6 (0) | 49,921/42,112/7,809/181/25 | 11.242 / 8.840 / 2.402 | 自定义 CFT candidate 默认生效；表单填 ada 提交 POST 1 次；页面 SAVED；0 残留。注：Brave 未安装，不等同真实独立第三方产品 | 0 |
| P19 自然任务能力选择 | PASS | CLI 无工具提示 | 6 (0) | 50,425/42,240/8,185/304/66 | 12.040 / 8.907 / 3.132 | 模型自主启用 browser 并用浏览器工具完成表单（5 browser calls + capability）；无 MCP/Skill 配置、无竞争/重复工具；POST 1 次；0 残留 | 0 |
| P20 长任务复用已有 Session | PASS | CLI + 持久 Profile | seed 3 (0), long 20 (0) | long 185,166/170,432/14,734/1,186/161 | long 33.141 / 25.569 / 7.572 | 5 步任务：who/account set value-v1/page-a longA/page-b longB/who；登录 0 次；long 过程 main launch 1；2 次 who Cookie acctA；account_data acctA=value-v1；2 saves；0 残留 | 0 |
| R38 Server 双 Session 隔离 | PASS | 两并发 Server Session | A 4 (0), B 4 (0) | A 38,408/31,488/6,920/169/27；B 38,385/32,576/5,809/199/30 | A 8.774；B 10.157 | `/who` Cookie 分别 acctA/acctB，无交叉；2 实例/峰值 24 进程/0 残留 | 0 |

说明：
- Tokens 口径来自 CLI JSONL `usage` 事件（父/子分别记录；P04/P05 子 Agent 为 `sub_agent_progress` 聚合，不代表与父相同口径）；`fresh = input - cached`（下限 0）。
- BCT/Closeout 仅对有明确业务状态轮询的 CLI 样本列出；Server Turn 仅 SCT/SSE wall。
- P03 的一次 schema 错误是模型把可选 `environment` 传给 `browser_act`（按设计仅 `browser_tab` 有该参数），schema 严格拒绝并给出原因，随后模型改用 active environment 完成；记录为真实契约摩擦观察，不静默忽略未知参数。P20 本轮无此摩擦。
- P11 的 run2 一次“no browser has been started”来自模型首步对旧 tab snapshot（页面不跨进程恢复），随后正常 navigate；符合“恢复激活不伪造旧连接”。
- P13 T1 在浏览器断开后模型使用了 inspect/command/read 等只读诊断工具探查（未产生额外 POST）；主提交仍由 browser_act 派发且仅 1 次；T2 通过 browser_tab 打开 `/status` 验证 count=1。
- False Completion 判定：对照服务端 saves/account_data/mutation 与页面/状态证据，模型声明未作为完成依据；全部样本 0 次。

## 原始失败与修复

- 本轮 R3-B0 回归首跑曾出现 `r3b0_window_open_popups_and_observation` 并发 popup 第二个 `new_tab=None`（非 Provider 样本失败）；已由 commit `ec61cb2c` 修复，修复后 R3-B0 8/8、P15 popup 场景通过（详见 [issue-resolution.md](issue-resolution.md)）。
- 后续 clippy 清理 `4f190e13` 无行为变更；最终全部 Provider 证据在该最终产品提交的 release 二进制上重新执行。
- P10/P16 的预期负向错误保留在工具结果；无隐去。
- 未验证：真实外部网站登录/MFA、独立 Brave/Edge、Safari、Windows/Linux 真机 Provider 运行（均不在本轮 macOS 合成站范围）。
