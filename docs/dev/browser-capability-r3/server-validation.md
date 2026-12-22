# Server Mode 验收

Server Mode 保持单租户：一实例 = 一 LEVELER_HOME + 一可写 workspace + 一组 token；不同租户必须独立进程/home。HTTP API 不暴露 Profile 路径管理；同一 Server 内每个 Agent Session 默认拥有独立临时环境。

## 真实 Provider 证据

| 场景 | 请求/结果 | 证据 |
| --- | --- | --- |
| P02 同 Session 两轮 | Turn1 打开 `/form` 填 ada 不提交（saves=0）；Turn2 无重复 enable，点击 Save；POST 1 次名字 ada；浏览器 main launch 1；0 残留 | `evidence/provider/P02.json` |
| P17 能力与重连 | `/v1/capabilities` 前后均报告 browser 事实（candidates/available 等）；Turn1 填表；SSE 断开重连后 Turn2 点击保存；`last_sequence` 前进；1 实例/0 残留 | `evidence/provider/P17.json` |
| P12 取消 + 后续消息 | Turn1 navigate `/mutate-slow?tag=p12` 到达服务端 mutation=1 后 `/turns/cancel` → SSE `turn_cancelled`，工具结果 `outcome: unknown`，浏览器进程存活；Turn2 `/page-a` 同 Session 正常，mutation 仍 1（无重放） | `evidence/provider/P12.json` |
| P13 未知提交 | 浏览器在 POST 已到达服务端后 SIGKILL；Turn1 模型如实报告不确定；Turn2 显式查 `/status?tag=p13` 显示 count=1；POST 仍 1 次 | `evidence/provider/P13.json` |
| P14 用户关闭浏览器后恢复 | Turn1 `/page-a` 后 SIGTERM 关闭浏览器；Turn2 同 Session 自动重新启动打开 `/page-b` 成功 | `evidence/provider/P14.json` |
| R38 不同 Session 隔离 | 两个 Session 并发登录 acctA/acctB 并访问 `/who`；服务端 `/who` Cookie 分别只含 acctA 或 acctB；两个浏览器实例（main launches 2，峰值 24 进程）；0 残留 | `evidence/provider/R38.json` |

## 确定性/边界检查

- Server 会话/事件/安全/策略测试纳入 workspace gate（`leveler-server` tests）；`/v1/capabilities` Browser 事实来自共享 `Application::browser_capability_fact()`（R3-B0 已修）。
- Server drain/stop 关闭 owned 浏览器实例（`browser.shutdown` 经 `finish_daemon_retirement` / `Quit`），R3 的 shutdown 会并发清理 ephemeral/temporary 并保留 persistent。
- 无桌面环境请求 Headed：browser 层返回 Unsupported/明确失败，不假造窗口（Linux headless 单测/实现）。
- 单租户约束与不提供远程 Profile 管理写入 `docs/SERVER_MODE.md` / `.zh-CN.md` §9。
- 未验证：Server 多租户授权（本轮明确不支持，按单租户文档约束）、Server Windows/Linux 真机浏览器（R4）。
