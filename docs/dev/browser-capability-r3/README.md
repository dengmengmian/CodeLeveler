# Browser Capability R3 — Unified Implementation (R3-B / R3-C / R3-D / R3-E)

> 状态：**macOS 真实验收通过（IMPLEMENTATION + VALIDATION COMPLETE）**；本地提交已完成，主线集成与最终清理见 [integration.md](integration.md)。Windows/Linux/Safari 真机覆盖留给 R4（DEFERRED/NOT_TESTED），不冒充全平台通过。

## 1. 范围与结论

本轮在 R3-B0 基线上完成批准方案 D（关注点分离：Candidate / Profile / Instance / BrowserSession / Tab/Ref-Generation）：

| 阶段 | 内容 | 结论 |
| --- | --- | --- |
| R3-B | 多实例、每 Agent Session 临时隔离环境、父子/兄弟隔离、懒启动、并发 single-flight、取消隔离、Profile 独占、Tab/Ref 归属 | **PASS** |
| R3-C | 持久命名环境（稳定 ID、0700/0600、owner marker、OS flock、独占/跨进程/CLI+Desktop 冲突）、临时/持久 × Headless/Headed、手动登录复用、Desktop 管理 UI、CLI 管理、旧数据原位兼容、移除配置 vs 删除数据 | **PASS** |
| R3-D | 会话环境选择持久化与重校验、Browser Lost/崩溃/重启、Host 正常/异常退出（Unix orphan guard）、未知副作用 `not_sent`/`outcome: unknown`、不自动重放、取消/排队继续、Server 会话隔离与重连 | **PASS** |
| R3-E | 同一最终候选（commit `4f190e137aca`，SHA-256 `a629b4da…`）上的真实浏览器、真实 Provider P01–P20 + R38、Desktop/CLI/TUI、持久登录 20/10/10 轮、性能、回归与确定性门禁 | **PASS（macOS）；跨平台/独立第三方/Safari 见剩余风险** |

核心事实：

- 每 Agent Session（含每个子 Agent）默认拥有独立 Browser Instance 与临时 Profile；父/子/兄弟不共享 active tab、cookie 或临时数据目录。
- 持久命名环境使用真实 OS Profile 锁独占；冲突明确返回 `ProfileBusy`（CLI 退出码 75），已有浏览器不被关闭；CLI 与 Desktop 跨进程冲突实测通过。
- 三个原生工具（`browser_tab` / `browser_act` / `browser_inspect`）保持不变；`browser_tab` 新增可选 `environment`（仅 Host-issued id）。Schema 从 904 增至 1005 tokens（+101，+11.2%）。
- 副作用语义：派发前拒绝 `outcome: not_sent`；派发后取消/断线/超时 `outcome: unknown`；成功 act 仅报告 `dispatched`（未确认业务完成）；不自动重放未知非幂等动作。
- 真实 Provider `taotoken/glm-5.3-taotoken`：P01–P20 与 R38 全部执行；**False Completion = 0**；业务结果以本地合成服务端请求/状态为准。
- 本轮验收修复了一个并发 Popup 归属竞态（R3-B0 回归实跑发现，`ec61cb2c` 修复并新增确定性测试）。

## 2. 最终候选身份

| 项 | 值 |
| --- | --- |
| Worktree / Branch | `CodeLeveler-browser-r3` / `browser/r3-session-profile-runtime` |
| 最终产品 commit / tree | `4f190e137acaae76550cbbad50d134e9fb16ee04` / `95dda44e4e20e394cc5eb52f60a930dd2ff9aa61` |
| Binary | `target/release/leveler`，`1.0.30 (4f190e137aca)`，SHA-256 `a629b4da4b06765a731be59038174d8900827c151a441aafce3a43ef1b1396dc`，94,249,168 bytes |
| 构建 | 干净源码（无未跟踪生产改动）执行 `cargo build --release -p leveler-cli --bin leveler --locked` |
| 安装版（未改动） | `/opt/homebrew/bin/leveler` `1.0.30 (712a3e40b852)` SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12` |

## 3. 文档索引

| 文档 | 内容 |
| --- | --- |
| [report.md](report.md) | 总结报告与结果总览 |
| [source-identity.md](source-identity.md) | 基线、提交、tree、二进制身份 |
| [architecture.md](architecture.md) | 当前与目标架构、职责边界 |
| [ownership.md](ownership.md) | Candidate/Profile/Instance/Session/Tab/Ref 所有权 |
| [implementation.md](implementation.md) | 代码实现与 TDD 证据 |
| [session-isolation.md](session-isolation.md) | Session/父子/兄弟隔离与会话选择恢复 |
| [multi-instance.md](multi-instance.md) | 多实例、并发启动、崩溃隔离 |
| [multi-agent.md](multi-agent.md) | 真实多 Agent 验收（P04/P05 + 机械测试） |
| [profile-lifecycle.md](profile-lifecycle.md) | 持久/临时环境生命周期与 CLI/Desktop 管理 |
| [profile-security.md](profile-security.md) | 路径/权限/锁/数据删除安全边界 |
| [profile-compatibility.md](profile-compatibility.md) | 绑定、版本升级/降级、legacy 兼容 |
| [browser-modes.md](browser-modes.md) | 四种 Headless/Headed 组合与模式切换 |
| [session-resume.md](session-resume.md) | 激活恢复、环境选择恢复、同 Session 连续性 |
| [recovery.md](recovery.md) | 崩溃、Host 正常/异常退出、孤儿清理、Server 重连 |
| [side-effect-integrity.md](side-effect-integrity.md) | 未知结果、不重复提交、负向证据 |
| [desktop-validation.md](desktop-validation.md) | 真实 Electron/Desktop 验收与截图 |
| [cli-tui-validation.md](cli-tui-validation.md) | CLI 验收与真实 PTY TUI |
| [server-validation.md](server-validation.md) | Server Mode 能力、连续性与会话隔离 |
| [real-browser.md](real-browser.md) | 真实浏览器矩阵 R01–R46 |
| [real-provider.md](real-provider.md) | 真实 Provider P01–P20 + R38 |
| [regression.md](regression.md) | R1/R2/R3-B0 回归 |
| [performance.md](performance.md) | 性能、进程、内存、磁盘、Token |
| [issue-resolution.md](issue-resolution.md) | 缺陷关闭台账 |
| [integration.md](integration.md) | 本地提交、主线集成、清理 |
| [final-gates.md](final-gates.md) | 完整独立状态门禁 |

## 4. 证据目录

`evidence/`：

- `provider/`：P01–P20、R38 原始脱敏 JSON 摘要与请求/业务事实；`provider-summary.json` 聚合。
- `real-browser/`：R3-B/C/D、R3-B0、R2 real 与副作用测试日志。
- `desktop/`：真实 Electron 验收 JSON 与 4 张脱敏截图（zh 打开/整页、删除确认、en）。
- `cli/`：CLI 11 步验收 JSON。
- `tui/`：真实 PTY 屏幕与验收 JSON。
- `performance/`：启动/发现/Profile/Headless/Headed/并发实例/磁盘/无 Browser Agent/Schema token。
- `final-gates/`：确定性门禁、fmt/check/clippy/arch、clean build、安装版未变与清理日志。

## 5. 使用快速示例

```sh
# 零配置：直接让 Agent 用内置浏览器（每个 Agent Session 临时隔离环境）
# 持久环境（Desktop 设置 → Agent 与技能 → 浏览器环境，或 CLI）
leveler browser profiles create --name Personal --browser chrome --mode headless --kind persistent
leveler browser profiles list
leveler browser profiles open Personal --headed      # 手动登录，关闭窗口后数据保留
# 任务中把 Host-issued 环境 id 交给 Agent（browser_tab 的 environment 参数）
# "Use browser environment prof_xxxxxxxxxxxx to open http://127.0.0.1:PORT/who"
leveler browser profiles remove Personal             # 只删配置，保留数据
leveler browser profiles delete-data Personal --confirm
```
