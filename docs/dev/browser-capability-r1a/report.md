# R1-A 总报告

## 结论

R1-A 达到本阶段验收范围：修复了一批已确认的 Browser 可靠性、安全、生命周期、权限与测试真实性问题；真实 Chrome for Testing 与真实 Provider 验收通过；负向路径、进程清理与环境隔离有可复查证据。当前未解决或故意留到后续阶段的事项在「剩余限制」中明确列出，不冒充已完成。

- 基础提交：`c78171b74cdbe4b3860285ee9cf25080f61e2991`（tree `66989b25cfe3bbb15a6594ef8754ec12d38bca81`）
- 分支/Worktree：`browser/r1a-reliability-safety` / `CodeLeveler-browser-r1a`
- 产品提交：`27fca3fb5313539481cce680f7a264fc5114cd69`（tree `9d2c3fe4c16d2992e487ccb4a948ef4a64f974a3`）
- 候选 release 二进制：`target/release/leveler`，`1.0.30 (27fca3fb5313)`，SHA-256 `96c19e6f8144b39388966d307bd0b3b61dfa7e824c8dd4c1aafd16b23607e7ac`
- 本机安装版未被替换（仍是 `/opt/homebrew/bin/leveler` `1.0.30 (712a3e40b852)`）
- 未 push、tag、release，未改 Homebrew symlink，未改用户浏览器配置/默认浏览器/真实 Profile。

## 范围与改动概要

改动落在现有职责边界内，没有新增 crate/trait/Manager/Registry/权限系统/工具：

| 模块 | 改动 |
| --- | --- |
| `capabilities/leveler-browser` | 静态候选/可执行校验；`process.rs` 最小环境白名单与诊断；CDP/WebDriver 快速退出观察、stderr 有界捕获、进程组/Job 回收、幂等 shutdown/Drop 兜底；CDP pending RAII 与断线结算；`status()` 真实 liveness；切换冲突与目标预校验；metadata 目标规范化与 click/redirect 防护；取消/失败测试 |
| `domains/coding/leveler-tools` | Browser 工具改用 `full_execution()`；`browser_inspect` risk=Network；修正共享 profile 文案；权限矩阵测试 |
| `products/codeleveler/leveler-app` | 设置投影增加 `state`/`launch_verified`/`note`，静态候选不再伪装为已验证可用 |
| `products/codeleveler/leveler-cli` | headless `run`/`run parallel`/`run --resume`/`eval` 显式 `browser().shutdown()` |
| `products/codeleveler/desktop` | 设置菜单 badge 显示「待启动验证」而非隐去不可用/候选差异 |
| `tests` | `selection.rs` 改用受控 `EnvSnapshot` fixture；真实浏览器 `acceptance.rs` 默认 `#[ignore]`、缺环境 BLOCKED；本地 HTTP fixture 支持 302 |

## 已验证结果

| 验证 | 结果 |
| --- | --- |
| 单元/集成确定性测试 | `leveler-browser` 56 lib + 6 selection；`leveler-tools` 472 lib；`leveler-app` 781 lib；workspace 测试、check、clippy、fmt、arch 通过 |
| TDD Red→Green | 见 `evidence/red-green.txt`（包括环境泄漏、30s 失败、后代存活、status 假 Live、metadata 变体、切换冲突、pending 等） |
| 真实浏览器 | Chrome for Testing 159.0.8154.112（隔离临时 Profile）12/12 通过：点击/表单/导航/状态/公网/多 Tab/截图/Console/Network/PageErrors/取消/强杀断线/关闭清理/metadata 防护 |
| 真实 Provider | `taotoken/glm-5.3-taotoken`，候选 release 二进制：A 自然任务、A 显式任务、B JS 错误、C 失败网络、D 多 Tab、E 启动失败解释、F 取消与恢复全部按要求记录；无 False Completion；每次运行后无 Chrome 残留 |
| 前后对比 | 启动失败工具耗时从 30,035ms 降至 572ms（20 次确定性样本中位数 230.28ms）；设置扫描热中位数 0.34ms vs 0.36ms；CLI startup 8.71ms vs 8.62ms；正常首次导航 556ms vs 970ms（各 1 次 Provider 样本，另有 10 次 probe 中位数 525.32ms）；无额外进程 |
| 架构/回归 | `./dev arch` PASS；workspace check/clippy PASS；workspace tests PASS；`leveler-browser`/`tools`/`app` 受影响测试全部通过 |

## 剩余限制与未验证项（不冒充 PASS）

1. **CUA vendor 环境隔离**：提示词禁止修改 vendored CUA Driver 内核；本轮只确认并记录 CUA 独立边界，未修改 vendor。原生 Chrome/Edge/Chromium 与 Safari WebDriver 启动路径已按最小白名单修复并测试。
2. **metadata 不是网络出口边界**：本轮实现并真实测试了导航目标、click 与 localhost 302 redirect 的非 Full 拒绝及编码规范化；页面自身的 fetch/WebSocket/subresource 请求仍可能尝试访问 metadata。CDP `Network.setBlockedURLs` 作为 best-effort 安装，Chrome for Testing 159 实测未证明能拦截 top-level redirect。文档/工具文案已明确此限制，不称安全网络边界。
3. **Safari 真机**：`safaridriver` 静态候选与错误快速路径已实现/单测；未以真实 Safari 做验收（避免触碰用户 Safari 设置/窗口），Safari 隔离窗口/Remote Automation 行为仍是 NOT_TESTED（R4 范围）。
4. **Windows/Linux 实机**：只做了编译、平台条件代码与确定性单测；未在真实 Windows/Linux 机器验收，标 DEFERRED（R4 范围）。
5. **多 Session/子 Agent/Profile 架构**：I-15/I-16/I-18 未重构，保持 R3；本阶段只避免当前改动触达的不变量回归。
6. **headless `--resume` 的 browser capability 激活恢复**：真实 Task F 取消验证发现，headless chat 会话恢复后浏览器能力激活未恢复，模型误以为已激活而未重新 `capability(enable)`；本轮不作为 R1-A Browser 核心缺陷修复（属能力/恢复连续性范围），Task F 取消后的恢复用同一隔离环境的新进程成功完成，Browser 层同 Session 取消复用由真实验收覆盖。记录为 R3/恢复连续性遗留观察项。
7. **TUI/Server/Desktop 全真实浏览器退出**：CLI headless 与库路径已真实运行验证；TUI/Server 共用 `InProcessRuntimeClient::finish_shutdown -> browser().shutdown()` 路径已检查，未在本轮独立跑完整 TUI/Server 真实浏览器任务；R4 产品矩阵范围补齐。
8. **强制 SIGKILL**：CLI 被 SIGKILL 时无机会执行 Drop/async shutdown，无法保证回收；本轮在一次误跳过测试中实际观察到该平台限制并已清理自有进程，文档如实记录。正常取消、错误、退出、Drop 路径均回收。

## 最终状态

见 [README.md](README.md) 与 [integration.md](integration.md)。R1-A 的 `R1A_OVERALL_CLOSURE` 在本阶段当前可执行范围内为 PASS；上述未验证项按范围标记 DEFERRED/NOT_TESTED，不冒充跨平台或 Safari 真机通过。