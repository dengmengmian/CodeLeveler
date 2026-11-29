# R6-B Windows Runtime 与进程生命周期

日期：2026-11-28  
结果：**PASS（已实测项）**

## 1. 启动与身份

- 安装版启动后，OS 进程表中的 Runtime 可执行文件是
  `C:\qlab\r6b-20261128\install\CodeLeveler\resources\runtime\leveler.exe`，
  `CommandLine` 包含 `desktop-bridge`。
- 安装版 Runtime `--version` 为 `1.0.29 (86dbc6ee368d)`，`runtime_info.build.dirty=false`，revision 与 manifest 的 `source.build_commit` 一致；Runtime SHA-256 `538d024a89625c8c7e9a03a924d90509c5bdb073ce3c25ed7cb54efd533d045c`（`evidence/install/windows-install-evidence.json`）。
- 安装器同时放置 `leveler-confine.exe` 与 `vcruntime140.dll`；`leveler-confine -- cmd /c exit 23` 在打包检查中透传 23。

## 2. 实测场景

| 场景 | 结果 |
| --- | --- |
| 首次启动 | 安装版 677–755 ms 到 UI + connected（隔离 HOME） |
| 重启复用 | `installed-dogfood`：重启后相同 `runtime_id`、相同 `pid`；历史计数一致 |
| 多 Desktop 实例 | `multi-desktop`：两个 Electron 进程共享同一 Runtime identity/pid；关闭第二个后第一个仍连接 |
| 多 Session | Dogfood/多实例测试创建多个 Session；工具/历史互不串 |
| 正常退出 | 无运行任务时窗口关闭退出；Runtime 在 10 s 空闲超时后不再运行（安装验收） |
| 工具子进程失败 | Artifact 测试退出码 7；MCP failure 工具真实失败 |
| 工具子进程树 | `cargo test -p leveler-execution --lib windows` 中 Job 取消/超时杀死孙进程用例通过 |
| 安装版真实 Goal | 20.5 s 完成，文件与 `update_goal` 状态一致，回到 Chat |
| 重启恢复 | Dogfood：2 条用户消息、7 条 assistant、1 个 receipt、无 phantom running row |
| Runtime daemon 强杀 | `recovery.mjs`：SIGKILL 服务进程后 Desktop 自动拉起新 Runtime，保持同一 Session/历史并继续对话 |
| Desktop bridge 强杀 | `recovery.mjs`：SIGKILL bridge 子进程后连接横幅出现并自动恢复，下一条消息成功，无需重开 Desktop |
| 供应商失败 / 工作区丢失 | `recovery.mjs`：真实错误显示、恢复后同一 Session 可用；删除/恢复工作区与预览文件均按真实状态处理 |

## 3. 未覆盖

- Desktop 主进程强制终止（而非正常关闭）后的 Host 恢复未单独注入；正常关闭/重启与 Runtime/bridge 强杀已覆盖。
- 内置终端 Windows 不支持，未纳入。
- `Execution Host` 的 Windows Job 保留修复已包含在基线；本轮未重复注入崩溃。
