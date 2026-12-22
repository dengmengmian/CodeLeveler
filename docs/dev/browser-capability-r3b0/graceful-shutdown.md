# B0-02 — 浏览器优雅关闭与持久数据完整性

## 根因

`CdpBackend::shutdown` 先发 `Browser.close`，随后立即 `BrowserProcess::reap()`：`killpg(SIGTERM)` → 固定 200ms → `killpg(SIGKILL)`。Chrome 退出前刷新持久 Cookie SQLite 可超过 200ms；SIGKILL 回滚未提交写入。R3-A raw 对照 2/4 丢全部 Cookie，P07 真实 CLI Cookie DB 为空而 LocalStorage/IndexedDB 保留；本轮 Red 基线 8/8 轮生产关闭丢持久 Cookie（`evidence/red-browser.txt`）。

## 修复（Owner：`leveler-browser` 进程生命周期）

- `CdpBackend::shutdown`：幂等闸门（`shutdown_gate` + `shutdown_done`）；先置 `Connection.closing` 拒绝新操作（只允许 `Browser.close` 本身）→ 发 `Browser.close`（响应预算 2s，Chrome 常直接关 socket）→ 等待主进程自然退出（`GRACEFUL_EXIT_TIMEOUT = 5s`）→ 若未退，SIGTERM 并等待 2s → 仍不退 SIGKILL 并等待 1s → 对本实例 process group 残余后代（renderer/helper）SIGTERM 最多 500ms → SIGKILL 最多 500ms。`mark_dead` 结算所有在途 pending 等待者为 `Disconnected`。
- 进程以 `process_group(0)` 启动，只对本组发信号，不误杀无关 Chrome/进程；Drop 保留异常兜底 SIGKILL（非优雅路径）。
- 启动/握手失败仍用快速 `reap()`（明确异常路径，不承诺 flush）；失败清理释放 Profile 锁、仅回收本轮自建进程组。
- 预算依据：本机新 Profile 自然退出实测 46–161ms（20 轮 cookie 测试 46–71ms + 3 样本 perf 131.7–160.9ms），历史 R3-A 75–130ms；5s 给慢盘/高负载留余量，避免固定 sleep。
- WebDriver/Safari 路径保持既有 driver session delete+reap；Safari 真机未测。

## 验证

| 测试 | 结果 |
| --- | --- |
| unit `graceful_shutdown_waits_for_natural_exit_and_flush`（慢 flush 450ms 脚本） | PASS：finish_shutdown 等自然退出并观察到 marker；旧式 200ms 强杀会失败 |
| unit `graceful_shutdown_escalates_when_browser_refuses_to_exit`（忽略 TERM） | PASS：有界 <2s，升级 SIGKILL，主+后代 0 残留；重复调用 no-op |
| unit `r3a_launch_timeout_is_distinct_and_reap_is_idempotent` / failed launch cleanup | PASS |
| 真实 `r3b0_shutdown_after_browser_already_exited_is_bounded_and_clean` | PASS：SIGKILL 主进程后 shutdown 32ms 结算，残余后代清理 0，重复 shutdown 正常 |
| 真实 20 轮持久性 `r3b0_graceful_shutdown_preserves_persistent_data_20_rounds` | **20/20** 持久 `r3b0_sid` Cookie 服务端收到 + 页面 cookie 显示；**20/20** LocalStorage；**20/20** IndexedDB；每轮新随机合成标记；每轮 2 次启动并退出后 0 个带该 Profile 的 Chrome 进程 |
| 20 轮关闭耗时（含 Browser.close 响应+退出+回收） | avg **56.4ms**，max **71ms**（`evidence/graceful-20rounds.json`）；perf 探针（已加载页面、含 window.open 后）3 样本中位 **157.1ms**（131.7–160.9ms，`evidence/performance.json`） |
| 真实已有实例/无关进程保护 | `acceptance shutdown_leaves_no_process_behind` PASS（11→0，无关进程存活）；冲突测试 A 持续存活 |
| 真实 Provider | P05 登录→CLI 正常退出→新进程重启 `/who`：服务端 Cookie `r3b0_sid=ada07712` 保留，模型读出 cookie/ls/idb 三项（`evidence/p05.json`） |

## 契约与限制

- Session Cookie 不要求跨重启保留（真实行为可消失）；持久 Cookie/LS/IDB 在正常关闭下保留。
- **强制终止（SIGKILL/崩溃）不保证持久数据完整**：不伪造正常关闭语义；R3-D 负责崩溃孤儿与恢复。
- 正常关闭超时路径明确升级并回收，不永久等待；生产代码不读取/修改 Cookie SQLite，不复制 Cookie。
- “正常关闭”与“异常关闭”区分：`finish_shutdown`（成功路径）vs `reap`/`Drop`（异常兜底）。
