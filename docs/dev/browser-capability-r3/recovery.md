# 恢复与异常生命周期

| 场景 | 行为 | 证据 |
| --- | --- | --- |
| Browser 意外崩溃 | `CdpBackend::is_live` 检测子进程退出；实例标记断开/清理；其他 scope/环境不受影响；旧 Ref 因 generation epoch 失效；下一次操作重启新实例 | `r3b_crash_is_isolated_and_restart_invalidates_old_refs`；P13 浏览器提交中被 SIGKILL（`outcome: unknown`，后续显式查询 mutation=1） |
| 用户主动关闭浏览器 | 状态检测 Closed/释放 profile lock；同 Session 下一轮自动重新启动并可继续；持久数据保留 | `r3c_manual_open...`（KILL 后检测 Closed 重开）；P14（SIGTERM 用户关闭，下一轮 `/page-b` 成功，新 main PID，0 残留） |
| Host 正常退出 | `shutdown` 优雅关闭所有 backend、reap 进程组、清理 ephemeral/temporary；persistent/legacy 保留；CLI/Desktop daemon/Server drain 均调用 shutdown | 全部 Provider 样本 0 残留；r3b/r3c/r3d；CLI accept；Desktop；Server P17/R38 |
| Host 异常退出（SIGKILL，Unix） | 每个 BrowserProcess 启动 `/bin/sh` pipe 守卫；宿主未 disarm 即死时守卫关闭所属进程组；下次启动仅清扫标记且无锁的 stale ephemeral；持久 Profile 数据保留；OS 释放 flock；无关进程不被杀 | `r3d_host_crash_orphan_guard_reaps_browser_and_ephemeral_profile`（unrelated sleep 存活）；`r3d_cross_process_profile_lock_and_sigkill_release` |
| 残留 Profile 锁 | OS flock 随持有进程死亡自动释放；启动不被旧 lock 文件永久阻塞；不删除未知/legacy 目录 | 同上 cross-process SIGKILL → 新进程成功使用保留的持久 Profile |
| 关闭竞态 | 优雅关闭等待进程组退出并 disarm guard；Drop 兜底 killpg；已退出 browser shutdown 有界清理（r3b0 验证 19–31ms） | `r3b0_shutdown_after_browser_already_exited_is_bounded_and_clean` |
| Server 重启/reconnect | SSE 断线不取消在途工作；重连先 snapshot 再继续；Server drain 走 `finish_daemon_retirement` → `browser.shutdown` | P17 reconnect 后继续同 Session；R38 stop 后 0 残留；Server 生命周期文档 |
| Desktop daemon | UI 窗口关闭/重开沿用既有 daemon idle（30 分钟）策略；不因 UI 断开取消正在运行任务；结束 daemon 时 shutdown 浏览器 | Desktop acceptance 重开设置状态保持；Desktop bridge run 始终 shutdown（错误路径同样清理） |
| 备份/未知副作用 | 恢复不自动重放未知非幂等页面动作；crash window 需显式验证/确认 | [side-effect-integrity.md](side-effect-integrity.md) |

平台边界：Unix orphan guard 仅在 Unix 编译；Windows 继续使用既有 JobObject/KillOnDrop 进程树机制，Windows 真机 SIGKILL Host 实验未在 R3 执行（DEFERRED R4）。
