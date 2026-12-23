# Server Mode 验收（隔离本地，单租户）

环境：最终候选 `1.0.30 (f564963bb263)` / `82c71f…`；隔离 `LEVELER_HOME` + 独立 workspace + 随机 token（`secrets/`，不输出）；`leveler server --listen 127.0.0.1:<port> --token-file … --allow-full-access --auto-approve --shutdown-grace-secs 5 --ready-file …`；本地受控 HTTP 站；真实 GLM Provider（Server Turn 通过 HTTP/SSE 提交并核对 snapshot/服务端状态）。未触碰任何在线 Server。证据：`evidence/server/server-scenarios.json`（T08、MA06/07/09/10、ISOLATION、SHUTDOWN）、`drain-active-turn.json`。

| 场景 | 结果 | 关键事实 |
| --- | --- | --- |
| 单租户/隔离 home/token | PASS | 独立 home/workspace/lock；token 文件在 secrets/0600；ready 文件无 token；`SERVER_NO_LEAK`：home/profile/secret 路径泄漏 false，API/ready token 泄漏 false，log token/路径泄漏 false；404 错误体仅 `session_not_found` 无内部路径；已认证 API 可见 bound workspace 路径（文档契约字段，非 profile 泄漏） |
| capabilities | PASS | `/v1/capabilities` 报告 browser fact：available=true、candidate chrome-for-testing:6b400d65、2 CFT candidates、Chromium path、Safari webdriver、tool_available=true/default_available=true/installed=true；full_access_allowed=true/auto_approve=true；api_version=v1；protocol 1.24 |
| 两 Session 隔离 | PASS | 并发 Session A/B 各自 ephemeral 浏览器；`/who` Cookie 分别 acctA/isoA 与 acctB/isoB；最终账号/标记正确；2 launches/peak24/0 残留；server rc0 |
| 同持久 Profile 冲突（MA06） | PASS | Session A 以 Shared 环境 `/who` 持有真实浏览器 PID；Session B 请求同 env 得到 `browser profile busy: browser environment 'Shared' is already in use`，outcome 未发送、无浏览器 page-a 请求；owner PID 存活；rc0/0 残留 |
| 浏览器故障恢复（T08） | PASS | 同 Session T1 PAGE A；SIGKILL browser main 84768；进程消失；T2 新实例 85136 打开 PAGE B 填 `recover-r4` Save，显示 SAVED；server save 1；2 launches；rc0/0 left |
| 两 Session 一崩一继续（MA07） | PASS | A/B 独立实例；kill A pid 85921→消失；B 保持同 pid 86223 继续填 `ma07b` SAVED；A 后续恢复新实例 PAGE A；3 launches/peak24/0 left/rc0 |
| 同 Session 多轮环境切换（MA10） | PASS | 同 session 3 turns；A/B/A who cookies 顺序 acctA/acctB/acctA（srvA/srvB/srvA）；2 persistent profiles 各自锁；2 launches/peak20/0 left/rc0 |
| 客户端断开/重连（MA09） | PASS | Turn1 点击 slow submit 后关闭 SSE 0.8s；任务继续；server mutation=1/POST=1；重连收到新 snapshot；T2 status 报告 count=1；无自动重放；1 launch/peak13/0 left/rc0 |
| 正常关闭（SIGTERM，空闲） | PASS | rc=0，duration 0.14s，浏览器 PID 88010 清理，leftover=[]；turn final PAGE A 正常 |
| 崩溃关闭（SIGKILL host） | PASS | host SIGKILL → orphan guard 清理 owned browser，等待后 leftover=[]；同一 home 重启 Server 成功；新 Session 正常打开 PAGE B；最终 SIGTERM rc0/0 left |
| 活跃 Turn 超过 grace 强制关闭（额外观察） | 预期 exit 1 | 发送消息后 1s SIGTERM，5s grace 到期：rc=1 duration 5.12s；日志 `server drain did not complete inside grace window; forcing runtime shutdown`、`reaped zombie running turns reaped=1`、stale ownership warnings；未复现 Tokio panic；结果按 unknown/恢复，不自动重放；文档记为契约限制（需足够 grace 或等待完成） |
| 进程/清理 | PASS | 所有场景结束 0 浏览器/Server 残留；Server drain/shutdown 调用共享 Browser shutdown；ephemeral 清理、persistent 保留 |
| 未测/限制 | 多租户非产品支持；在线生产 Server 未触碰；Windows/Linux 真机 Server 无（DEFERRED）；Safari/外部认证无 | — |
