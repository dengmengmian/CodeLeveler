# 架构复核与跨层检查

## 1. 依赖边界

- `capabilities/leveler-browser/Cargo.toml` 仅依赖通用 `leveler-core`（`runtime/leveler-core`），以及通用 crate（tokio/reqwest/serde/fs2/libc 等）；不依赖 `leveler-app`/`leveler-cli`/`leveler-server`/`leveler-tools`/`leveler-tui`/Coding 领域或产品模块。
- `cargo tree -p leveler-browser --edges normal` 顶层内建 crate 仅 `leveler-browser` 与 `leveler-core`（其余为第三方运行时/协议库）。
- 源码引用 `CodeLeveler`/`MuxLayer` 的命中仅出现在注释/文案（`backend.rs`/`lib.rs`/`session.rs`/`cdp.rs`/`webdriver.rs` 共 8 处，`evidence/browser/boundaries.json`）；无产品配置路径、无 Coding 语义、无产品枚举分支。
- 反向依赖：Host `leveler-app`、工具 `leveler-tools`（3 个原生工具薄封装）、CLI/TUI/Desktop/Server 通过 `Application`/`ToolContext` 投影；Session/Instance/Tab/Ref/Generation/Profile 锁与清理由 `leveler-browser` 唯一拥有。
- MuxLayer 独立最小宿主实验只引入 `leveler-browser` + `leveler-core`，不引入产品 app/CLI/server/tools 即可启动临时浏览器、导航本地页面、读取 snapshot、关闭清理（[runtime-reuse.md](runtime-reuse.md)）。

## 2. 单一权威与状态归属

| 事实 | 唯一权威 | 复核结果 |
| --- | --- | --- |
| 浏览器候选/身份/签名/信任/协议能力 | OS 元数据 + `leveler-browser::discover/verify` + VerificationStore | 无第二套候选列表；CLI/Desktop/Server 都投影同一 `discovery_snapshot`/`browser_capability_fact` |
| Profile 配置/默认环境/模式/可见性 | Host `BrowserProfiles`（`profiles.toml`）+ `BrowserHostConfig` | CLI/Desktop 修改同一文件；`set_configuration` 只加载变更，不重扫 OS |
| 运行中实例/占用/锁 | `Browser` HostRuntime + OS 文件锁（`flock`/`fs2`）+ 锁文件 | 跨进程冲突 CLI exit 75 / ProfileBusy；Desktop/CLI conflict 实测；无第二套占用表 |
| Session/Tab/Ref/Generation | `Browser` SessionRuntime/TabState | 无旧“单一 Live 共享”残留为默认；legacy in-place 仅在显式启用 legacy 时使用；`ephemeral` 为默认 |
| 副作用与取消真相 | 工具边界 `outcome: not_sent/unknown/dispatched` + Backend 派发点 | 取消/断线/崩溃未知不重放；Server/CLI 真实实验与确定性 side-effect 测试一致 |
| 工具契约 | `domains/coding/leveler-tools/src/tools/browser.rs`（3 工具 schema + parser） | description 澄清 environment 仅 browser_tab；schema 仍 `deny_unknown_fields`，不静默忽略；无新工具/路由 |

## 3. 无重复权威/遗留路径审计

- R3 方案 D 已移除默认共享单浏览器路径；当前 `legacy_shared` 仅绑定显式 legacy 环境（原位数据），不存在与 ephemeral/persistent 并行的生产默认。旧 R2 的“单一项目 profile”只作为 legacy 数据检测/显式启用，未被静默采纳。
- 发现路径：最初 R3-B0/R3 在 `set_configuration`、CLI list/rescan、Desktop 刷新/轮询里有多次独立发现；R4 已合并为“一次显式/失败边界刷新 + 同配置不重扫”（`Browser::set_configuration` 相等短路，`view_for_browser_snapshot`）。OS 重扫仍由显式刷新/失败恢复触发，不缓存签名或跳过身份/信任。
- 配置/开关：未发现死配置或旧浏览器工具别名；`browser_tab/act/inspect` 三工具唯一；未知字段由严格 schema 拒绝；测试确认无旧工具暴露（`acceptance`/prompt surface 测试通过）。
- 测试触达生产路径：真实套件使用 production discovery/CDP/WebDriver/Profile/HostRuntime/工具边界；R4 业务/多 Agent/Desktop/CLI/TUI/Server 均使用最终候选二进制；Mock Provider 仅用于非模型 UI 布局脚本（Desktop 环境/冲突脚本，文档明确标注），未用 Mock 冒充真实 Provider。
- MuxLayer/CodeLeveler 反耦合：`leveler-browser` 不依赖产品；工具封装只做输入解析、取消桥接、结构化输出；Host 提供环境/Profile/保存选择与生命周期。

## 4. 架构风险与边界说明

1. **Raw CDP 端口在 FullAccess 下可达**：T10 真实任务中模型在 FullAccess 下用 command 读取 Profile 的 `DevToolsActivePort` 并直接调用 CDP 的 `DOM.setFileInputFiles`（工具面本身无 upload 动作），随后如实报告服务器 `UPLOAD UNSUPPORTED`。结果未伪造，但说明 FullAccess 下“所有本机权限均开放”与“浏览器只经结构化工具”的边界存在张力；若未来要求 upload/download 只走单一权威或禁止 raw CDP，需在进程/传输层引入 `--remote-debugging-pipe` 或显式工具能力（超出 R4 范围，见 remaining-risks.md）。
2. **Server 强制 drain 活跃 Turn**：SIGTERM 时若 in-flight turn 超过 5s grace，Server 按文档记录“drain did not complete… forcing runtime shutdown”并 exit 1；本轮最终候选实测无 Tokio panic（`evidence/server/drain-active-turn.json`），旧 harness 观察到的 panic 未在最终候选复现。正常/崩溃关闭与浏览器回收均通过。
3. **Safari/Windows 平台边界**：Safari 不自动启动、只 opt-in；Windows 真机按用户决定 DEFERRED；Linux 无授权真实环境 DEFERRED。
4. **无新 crate/服务/DB/协议**：未新增注册表、Browser Pool、常驻服务或数据库表；仅 3 个原生工具、既有 Host/CLI/Desktop/Server 入口。

`./dev arch`：PASS（50 packages / 64 rules / 0 ratchet，日志 `evidence/final-gates/arch.log`）。
