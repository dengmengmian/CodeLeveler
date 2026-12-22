# R3-B0 提交、本地 main 集成与清理

| 项 | 值 |
| --- | --- |
| 专项 worktree | `/Users/mengmian/Develop/app/dengmengmian/CodeLeveler-browser-r3b0`（创建于 2026-12-22 21:07:21 +0800；最终合并后移除） |
| 分支 | `browser/r3b0-reliability-continuity`（从 main `96e340fe` 创建；最终完全合并后删除） |
| base | `96e340fe6813ccb5efe295f081d69ec90cbd2ea2`（tree `05faf4d6b3db9820f56a4eea325030eb9cfe46a2`） |
| 产品提交 | `82c2cb2d`（browser 修复）、`0ab6f51d`（capability 持久化 + server 投影） |
| 测试/探针提交 | `65a960d3` |
| 两阶段 snapshot 提交 | `f47a0dbc` |
| 初始文档/证据提交 | `d4dae8e68e5e96fd2d0000a5773a17e68d41d8d9`（tree `d51c66682e97a0592976fb629a61716c528ef139`） |
| 本地 main（集成前） | `96e340fe…`（与本轮起始一致；全程无并行 main 提交） |
| 集成方式 | 本地 fast-forward main `96e340fe` → `d4dae8e6`；未 push/tag/release |
| 最终真实验收候选 | 从干净源码 `d4dae8e6`（提交后构建，无未跟踪生产修改）执行 `cargo build --release -p leveler-cli --bin leveler --locked`：`1.0.30 (d4dae8e68e5e)`，SHA-256 `cb706bbf07816fbefe9ed21f6b096a3ecb4fee17582ef3d673c5bb7ebe2d3626`，size 93632224 |
| 真实复验 | 二进制身份核对；r3b0 real 8/8、acceptance 12/12、r2_real_browser 1/1；真实 Provider P01–P10 + Server 场景全部通过（最终证据 `evidence/`）；最终确定性门禁见 `final-gates.md` |
| 文档刷新与清理记录 | 最终文档/证据刷新提交、worktree/分支/临时资源清理及安装版不变核对见 final-gates.md 与 evidence/source-identity.txt、evidence/cleanup.txt |

## 清理范围

- 仅清理本轮自建资源：`/tmp/r3b0-exp`（运行工作区/测试脚本/临时 wrapper）、`/tmp/r3b0-evidence`、本任务 worktree 与本任务分支。
- 保留：用户真实浏览器/Profile、已安装 `/opt/homebrew/bin/leveler`、并行 `CodeLeveler-mindspace-r0` worktree、其他专项 worktree/分支与用户已有改动。
- 清理前确认所有本轮测试 Chrome/Server 进程为 0；worktree 无未提交改动；分支已完全合入 main（`git branch -d` 安全删除）。
