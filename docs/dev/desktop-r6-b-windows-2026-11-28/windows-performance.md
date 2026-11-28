# R6-B Windows 性能与资源

日期：2026-11-28  
状态：进行中

## 1. 记录项

| 指标 | 方法 |
| --- | --- |
| 冷启动（安装版 → 可交互） | Playwright 启动到 `#brand-version` + Runtime connected 的时间 |
| 热启动（重启 Desktop） | 同上，同一 Runtime |
| 首次模型响应 | 发送到首个 assistant delta（真实 Provider，记录网络条件） |
| 工具调用 | 工具开始到 settle |
| 大输出展开 | Artifact 分页 UI |
| 图片打开 | 媒体读取与渲染 |
| 长会话滚动 | 长历史脚本 |
| Memory 页面 | 打开与查询 |
| Goal 执行 | 真实 Goal 时长 |
| 空闲 CPU / 内存 | PowerShell `Get-Process` 采样（Desktop + Runtime + Host） |
| Daemon 退出残留 | 关闭后等待 idle timeout，进程表应为空 |

## 2. 约束

- 不与 macOS 做无条件的绝对比较；记录主机、Provider、网络和负载。
- 若出现卡顿、泄漏、无法恢复，按产品缺陷处理，不用性能数字掩盖。

## 3. 结果

待执行。证据：`evidence/performance/`。
