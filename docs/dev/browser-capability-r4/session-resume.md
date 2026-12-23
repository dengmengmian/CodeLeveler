# 会话连续性、跨进程恢复与环境选择恢复（R4-I / R4-K T06）

| 场景 | 最终候选结果 | 证据 |
| --- | --- | --- |
| 同进程/同 Session 多 Turn（Server） | P02/MA09/MA10 多次 turn 复用同 Session/浏览器实例（1 launch）；环境 A/B/A 切换 Cookie 序列正确、无串账号 | `server-scenarios.json` MA10：`who_cookies` A/B/A；3 turns 1 session；2 launches（Personal/Business 各实例） |
| 跨进程 `run --resume`（T06） | run1 填 Draft `step-one-r4` 保存；进程退出；run2 `--resume same sid` 首工具已暴露 `browser_tab`（激活持久），旧 tab snapshot 返回“no browser has been started in this session”（不伪造旧连接），随后 enable/导航同环境显示 `DRAFT step-one-r4`、改为 `step-one-complete-r4` 保存；server drafts 最终值正确；session_id 相同；run1/run2 各 1 次保存（无重放） | `business-acceptance.json` T06 |
| 额外 Resume 独立试验 | RESUME_2（/form run1 保存 resume2-run1 → resume run2 同环境确认/填 resume2-run2 保存）PASS；RESUME_3（/who run1 acctA → resume run2 同环境 /page-b 保存 resume3-run2）PASS；session_id 均保持，新动作各 1 次，无旧动作重放 | `provider/resume-trials.json`（3 个独立会话含 T06） |
| 跨进程环境选择持久化 | r3d selection test 通过；T06 run2 使用此前选择环境（model 在历史上下文中用同 env）；TUI resume old session 后同 env `/who` 得到 acctA/marker；未静默切换 | `business-acceptance.json`、`tui-acceptance.json`、real-r3d-recovery.log |
| Server 重连/断线 | MA09 SSE 断开期间任务完成、重连收到新 snapshot（不重放临时事件）、新 turn 正常；ISOLATION 两 Session 独立；server-scenarios |
| TUI Esc/队列 | 实 PTY：运行中追加 `FOLLOW-UP-R4`（Enter 作为 steer/等待投递），Esc 停止当前执行并把已接受文本晋升为下一轮；下一轮自动执行 page-b 并显示 PAGE B 与停止标记；`tui-esc` mutation ≤1（无重复提交）；resume 老 session 后继续成功；/new 切换新会话、/sessions 视图 | `tui-acceptance.json` 12/12 PASS |
| 不伪造/不自动重复 | 所有 resume/恢复样本核对 server 保存次数与 session id；旧 tab/旧 ref 失败如实返回；没有自动重放未知副作用；T06 run2 初始无浏览器状态如实报错后正常导航 | 各 JSON 计数 |
| 限制 | 真实浏览器页面 DOM 状态不跨进程恢复（仅 Profile 持久数据/Cookie/LS/IDB 与 Session 环境选择恢复）；旧 tab/ref 不跨进程复活；不把“--resume”当自动重放外部副作用 | T06/RESUME/TUI 结果 |
