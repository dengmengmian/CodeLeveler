# R6-B Windows Runtime 与进程生命周期

日期：2026-11-28  
状态：进行中

## 1. 启动与身份

- `main.cjs` 打包后解析 `process.resourcesPath/runtime/leveler.exe`；源码运行回退 `target/debug/leveler`（Windows 加 `.exe`）并支持 `LEVELER_BINARY`。
- Desktop 以 `leveler.exe desktop-bridge` 启动桥；桥通过 JSONL stdio 与 Runtime Host 通信。
- Runtime Host 使用 Windows named pipe（仅当前用户 DACL），并校验对端 PID/SID；不会误连旧 Daemon。
- 安装版启动后从 OS 进程表读取 `ExecutablePath` 与 `CommandLine`，确认运行的是安装目录中的 Runtime，而非 PATH 或其他构建。

## 2. 待验证场景

| 场景 | 方法 | 结果 |
| --- | --- | --- |
| 首次启动 | 安装版 + 隔离 HOME；看到 UI 并连接 Runtime | 待执行 |
| Runtime 自动启动/复用 | 重启 Desktop；比较 runtime_id/pid | 待执行 |
| 多 Desktop 实例 | 两个 Electron 进程同一 LEVELER_HOME；应连同一 Runtime，不产生第二个 Host | 待执行 |
| 多 Session | 创建多个 Session；工具/历史互不串 | 待执行 |
| Desktop 正常退出 | 无运行任务时退出；Runtime 按空闲超时退出 | 安装版验收已覆盖 |
| Desktop 崩溃 | 强杀 Electron；Runtime 继续；重开恢复 Session | 待执行 |
| 工具子进程失败 | `cmd /c exit 7`、异常退出；退出码/输出真实 | 待执行 |
| 工具取消 | 运行中停止；子进程树回收 | 待执行 |
| Goal 中断/恢复 | 真实 Goal + 重开 Desktop | 待执行 |
| Background Task | `persistent` 后台任务跨 Desktop 退出 | 待执行 |
| Unknown vs 已退出 | Host 被强杀后任务结算为 Unknown + loss，不伪造退出码 | 由 R6-A B9 + Windows host tests 基线；本轮复核 |

## 3. 控制与限制

- Execution Host 独立进程；Desktop/Bridge 退出不杀 Host，Goal 结束停止 Goal 任务。
- Host 自身加入 kill-on-close Job；Host 被强杀时清理后代，恢复不伪造退出码。
- `process-wrap` 的 `KillOnDrop` 不设置 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`；不能依赖它做孤儿清理（历史结论）。
- Windows 内置终端不支持，不纳入本轮交互验收。

## 4. 证据

待执行后补充：启动/重启 runtime_id、进程表、崩溃恢复截图、退出码、后台任务列表。
