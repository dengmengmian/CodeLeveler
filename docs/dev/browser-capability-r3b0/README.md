# CodeLeveler Browser Capability R3-B0 — Reliability, Continuity & State Integrity

阶段：R3-B0（独立缺陷修复，不启动 R3-B/C/D 完整架构改造）。记录时间：2026-12-22（CST/UTC）。
基线：R3-A 审计 `96e340fe6813ccb5efe295f081d69ec90cbd2ea2`（tree `05faf4d6b3db9820f56a4eea325030eb9cfe46a2`），R2 产品 `e2b6cba1` 为其祖先。

## 结论（结论先行）

七项 R3-B0 缺陷全部按 TDD Red→Green 定位根因、修复并真实验收关闭：B0-01 同 Session 恢复 Browser 激活、B0-02 优雅关闭持久数据、B0-03 window.open 冻结、B0-04 Popup 归属、B0-05 Snapshot/Generation、B0-06 Server Browser 能力投射、B0-07 同 Profile 启动保护。

- 同 Session 新进程恢复：3/3 独立 Session 首个真实 Provider 请求即 `active_capabilities=[Browser]`、13 tools（含 browser_tab/act/inspect）、schema 3900（较默认 2996 增量 904 = 三个 Browser 工具），不依赖重新 enable；2/3 模型未调用 `capability enable`，g2 模型在首步访问旧 Tab 懒启动报错后自行调用 enable（模型行为，非恢复前置条件）；3/3 真实完成任务（`p02.json`）。
- 持久 Cookie/存储：20/20 轮真实 Chrome for Testing 优雅关闭重启后持久 Cookie 保留，LocalStorage/IndexedDB 20/20 保留；关闭平均 56.4ms、最大 71ms（`graceful-20rounds.json`）；性能探针（含已加载页面/多数据）3 样本中位 157.1ms。强杀（SIGKILL）仍不保证 flush，已如实披露。
- window.open：移除导致 popup target 等待 debugger resume 的浏览器级 `Target.setAutoAttach`；显式 attach + `Emulation.setFocusEmulationEnabled` 保持后台页输入可用；20/20 轮点击成功（最大 33ms，旧版 15s 超时），Console/Network/PageErrors 观测保持有效。
- Popup 归属：只依据 CDP `openerId` 结构化证据；延迟 Popup 归其 opener Session，无证据的新页面保持 unowned，不再由点击者收养。
- Snapshot：只在成功后原子提交 Generation；每 Tab 串行化；两阶段 prepare/commit（snapshot.js 仅计算并挂 pending，验证实例/Tab/generation/element 连接后才写 DOM 属性）；失败/超时/取消不再破坏旧 DOM 标记或使旧 Ref 失效；重启使用 generation epoch 防止旧 Ref 复活。
- Server `/v1/capabilities`：复用 `Browser::capability_fact` 单一事实（同时服务每轮工具组合），保留 `available`/`product`/`reason` 兼容并新增 installed/supported_candidate/default_available/default_reason/tool_available/candidates/live/live_connected/live_capabilities 等字段。
- 同 Profile 第二实例：OS 独占 flock 先于一切 profile 文件操作；不删除已有 DevToolsActivePort，等待本轮新 endpoint；冲突返回结构化 `ProfileBusy`，第一实例不受影响。
- 真实 Provider P01–P10：全部完成业务目标或如实失败；False Completion = 0；取消样本副作用真实发生且未自动重放；同 Profile 冲突样本 B 如实报告 busy、A 持续可用。
- 最终候选、集成、清理与安装版不变见 [final-gates.md](final-gates.md) 与 [integration.md](integration.md)。

## 文档索引

| 文件 | 内容 |
| --- | --- |
| [report.md](report.md) | 总报告与 30 个问题回答 |
| [source-identity.md](source-identity.md) | 仓库/分支/worktree/HEAD/tree/安装版/浏览器/Provider 身份 |
| [implementation.md](implementation.md) | 代码修改、Owner、契约、迁移与回滚 |
| [issue-resolution.md](issue-resolution.md) | B0-01..B0-07 台账（历史证据/复现/根因/Owner/修复/Red/Green/真实验收） |
| [capability-resume.md](capability-resume.md) | B0-01 根因、Session 持久化、恢复语义、负向与验证 |
| [graceful-shutdown.md](graceful-shutdown.md) | B0-02 关闭预算、信号升级、20 轮持久性、边界 |
| [popup-ownership.md](popup-ownership.md) | B0-03 autoAttach 根因与修复、B0-04 opener 归属与 unowned |
| [snapshot-generation.md](snapshot-generation.md) | B0-05 提交语义、并发串行、epoch、DOM 与 Ref 不变量 |
| [server-capability.md](server-capability.md) | B0-06 共享事实 API、字段兼容、真实 Server 场景 |
| [instance-conflict.md](instance-conflict.md) | B0-07 Profile lock、端口文件保护、冲突与清理 |
| [real-browser.md](real-browser.md) | 真实浏览器验收矩阵 B01–B30 与重复实验 |
| [real-provider.md](real-provider.md) | 真实 Provider P01–P10 证据、指标、效率与边界 |
| [regression.md](regression.md) | R1/R2 回归保护、既有测试与已知基线失败 |
| [performance.md](performance.md) | R3-B0 前后性能对照与口径 |
| [integration.md](integration.md) | 提交、本地 main 集成、复验与清理 |
| [final-gates.md](final-gates.md) | 最终门禁状态与证据 |
| [evidence/](evidence/) | 脱敏证据：Red、真实浏览器、P01–P10、Server 场景、性能、CLI 启动 |

## 范围外（保留后续阶段）

R3-B（多实例/BrowserSession 租约/父子独立 scope/默认临时 Profile）、R3-C（Profile/Mode/UI/CLI 环境）、R3-D（完整未知副作用语义/崩溃孤儿守卫/Desktop 生命周期/Server 租户边界）、R3-E（最终统一验收）。Safari 真实运行、Windows/Linux 实机在当前 macOS 机器未验证（`NOT_TESTED`/`DEFERRED`）；独立 Brave/Edge/Google Chrome 产品未安装，第三浏览器回归用开放候选 CFT wrapper 验证并明确标注边界。
