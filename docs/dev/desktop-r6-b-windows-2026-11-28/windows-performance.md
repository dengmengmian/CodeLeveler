# R6-B Windows 性能与资源

日期：2026-11-28  
环境：Windows 11 build 26300，x64，真实 Provider `taotoken/deepseek-v4.1-flash-1017`，本机桌面会话。

## 实测

| 指标 | 值 | 来源 |
| --- | --- | --- |
| 安装（静默 per-user） | 19.3 s | 安装验收 |
| 安装版启动 → UI connected | 677 ms（首次）/ 819 ms（重启） | Dogfood |
| 首次 assistant 文本 | 4,674 ms | Dogfood |
| 首个工具调用 | 10,667 ms | Dogfood |
| 真实多文件 Chat 回合（含 Steer） | 34.5 s | Dogfood |
| 真实 Goal（文件 + update_goal） | 19.7 s | 安装版 Goal |
| 卸载 | 程序与快捷方式移除，数据保留 | 安装验收 |
| Runtime 空闲退出 | 10 s 超时后 `remaining_runtime_processes=[]` | 安装验收 |
| 工具大输出展开 | 30,002 行 / 165 KB，无丢失 | Artifact GUI |
| Desktop main 进程工作集采样 | 约 8.3 MB（采样点） | Dogfood |

## 说明

- 上述数值来自单次本机运行；未与 macOS 做跨条件比较，不作为平台快慢结论。
- 未发现明显卡顿、内存泄漏或无法恢复问题；长会话滚动与多显示器/高 DPI 的定量性能未单独采集。
- `working_set` 采样为 Electron 主进程在特定时刻的值，不代表整体内存；完整资源基线可在后续性能专项补充。
