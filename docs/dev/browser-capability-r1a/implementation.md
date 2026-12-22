# R1-A 实现说明

## 1. 发现与可用性真实性（I-01 / I-11）

- `capabilities/leveler-browser/src/discover.rs` 重写为两层事实：
  - `BrowserDiscovery::{Candidate, Invalid, NotInstalled}` 与 `BrowserCandidate { product, launcher, origin }`。
  - `Candidate` 只表示静态基础条件满足（存在、是普通文件/有效链接目标、Unix 有可执行位、按产品路径规则找到），不声明协议/操作能力已可用。
  - `validate_executable()` 只读元数据，不执行程序、不解析脚本内容；非可执行、悬空链接、目录、缺失路径返回明确原因。
  - `which()` 跳过无效 PATH 条目；不再把 `is_file()` 当可用。
- `discovery()` 固定目录与 PATH 全部通过传入 `EnvSnapshot`；`chromium_fixed_candidates` 使用 `env.var_os` / Windows 大小写不敏感读取；生产代码无 `std::env` 读取。
- `browser_config::view` 投影新增 `state`（candidate/unavailable）、`launch_verified: false`、`note`（候选未验证/失败原因/Safari caveat），保留旧字段 `available` 兼容。Desktop menu badge 对 candidate 显示「待启动验证」。
- `availability()` 仍对候选返回 Launcher，但错误信息区分 Invalid/NotInstalled 并带原因；首次 navigate 才启动并验证握手。

## 2. 启动失败快速返回与诊断（I-02）

- 新增 `capabilities/leveler-browser/src/process.rs`：最小环境白名单、`bounded_excerpt`（限制长度/单行/控制字符替换）、`exit_status_text`（Unix signal/code）。
- CDP `BrowserProcess::spawn`：`env_clear() + envs(browser_child_env(env))`；`stderr(Stdio::piped())` 由异步任务读取到 4KiB 有界缓冲；`wait_for_devtools` 每轮先 `try_wait`，子进程退出立即返回 `LaunchFailed`（含 executable、exit code/signal、stderr 摘要），不再等满 30s；超时返回 `Timeout{stage:"launch"}`。
- WebDriver `DriverProcess` 同样 env_clear/stderr/try_wait；`wait_for_driver` 观察 driver 退出并返回含 exit/stderr 的 `LaunchFailed`；超时为 `Timeout{stage:"launch"}`。
- 启动/握手/连接失败与取消路径统一 `reap()`；错误类型仍区分 `Unavailable`、`LaunchFailed`、`Timeout`、`Disconnected`。

## 3. 环境隔离（I-04）

- 原生 CDP（Chrome/Edge/Chromium）与 Safari `safaridriver` 子进程仅接收 allowlist：HOME/PATH/TMPDIR/locale/user/display/XDG/DBus/SSL cert/HTTP(S)/ALL/NO proxy；Windows 系统变量（SystemRoot/ProgramFiles/LOCALAPPDATA 等）。
- 不继承 Provider API Key、GitHub/云/MCP token、Runtime 私有变量、测试标记及其他第三方 secret；不是已知 secret 黑名单。
- 单测与真实 CFT 验收证明：`R1A_PROBE_SECRET` / `R1A_DRIVER_SECRET` 不泄漏，PATH/HOME 等必要变量保留，真实 Chrome 可启动与导航。
- CUA vendor 内部独立隔离问题按授权限制只记录，不修改 `vendor/cua-driver`。

## 4. 进程生命周期（I-05）

- Unix 子进程 `process_group(0)`；`BrowserProcess` / `DriverProcess` 保存 pgid 或 Windows Job Object wrapper。
- `reap()` 幂等（`reaped` atomic）：Unix SIGTERM→200ms→SIGKILL→wait；Windows Job kill；失败/取消/关闭/重复关闭都安全。
- Drop 兜底 Unix `killpg(SIGKILL)`，防止 panic/提前 drop 泄漏进程树；文档明确 SIGKILL 宿主本体的平台限制。
- 启动握手/连接失败立即 reap；Browser::ensure_live 先校验目标可用性再替换旧浏览器。
- Headless CLI `cmd_run`、`cmd_run_parallel`、`cmd_run_resume`、`eval_cmd` 显式 `app.browser().shutdown().await`（包括错误返回路径）；TUI/interactive、Server/daemon drain 复用现有 `finish_shutdown -> browser().shutdown()` 路径检查确认。
- 真实 Provider 每个任务结束、取消任务结束均检查无 Chrome 子进程残留；无关进程存活由验收/单元测试覆盖。

## 5. 共享切换保护（I-06 最低限度）

- 新增 `BrowserError::Conflict`（kind `conflict`，Display `browser resource conflict`）。
- `ensure_live(session, explicit)`：
  - 活浏览器 + 显式要求不同产品 + 其他 Session 持有任何 live tab → 返回 `Conflict`，不 shutdown、不破坏现有 Session。
  - 目标产品解析/availability 在 shutdown 旧浏览器之前完成；不可用目标失败时保留现有 live 浏览器。
  - 同产品/本 Session 自有 tab 仍按既有规则复用/切换。
- 完整多浏览器、per-session 隔离、子 Agent 独立 scope 保留 R3。

## 6. 权限与授权（I-08 / I-09）

- `BrowserTabTool`/`BrowserActTool`/`BrowserInspectTool` 的调用权限统一从 `policy.unrestricted_execution()` 改为 `policy.full_execution()`：
  - 仅 Full profile（且非 read-only、非显式 deny-network）授予 Browser unrestricted 级调用；
  - `ApprovedOnce`/`SessionGrant`/`ApprovedAlways`/`Rule` 不再绕过 tab ownership 或 metadata 目标拒绝。
- `BrowserInspectTool.risk()` 由 `Safe` 改为 `Network`；Restricted 下迎来正常 Network 审批路径，批准后 resolved policy 的 Internet scope 可通过工具网络门槛；网络 scope 检查保留。
- `--deny-network` 显式限制在 Full 下仍拒绝（`full_execution` 与网络 scope 双重约束）；Full 下的 metadata 目标仍按既有契约允许，不增加 Full 审批。
- 测试矩阵覆盖 ApprovedOnce/SessionGrant/ApprovedAlways/Rule、Full/Auto/Restricted、显式 network denial、跨 Session tab 与 metadata。

## 7. metadata 导航目标规则（I-10）

- `refuse_metadata_target` 与 `is_metadata_url` 统一 authority 解析：大小写、userinfo、端口、IPv6 bracket、尾点；IPv4 支持十进制/八进制/十六进制/1–4 段 legacy 形式（如 `2852039166`、`0xa9fea9fe`、`0251.0376.0251.0376`）；IPv6 覆盖 link-local `fe80::/10`、`fd00:ec2::254`、IPv4-mapped (`::ffff:...` 映射后判断) 和 metadata.google.internal/metadata.goog（含尾点）；另包含 100.100.100.200。
- 非 Full：
  - navigate 前拒绝初始字面目标；
  - CDP 安装 best-effort `Network.setBlockedURLs`；
  - CDP 监听 `Network.requestWillBeSent`，导航期间出现 metadata 请求立即中止等待并 `Denied`，重置 `about:blank`；
  - navigate/act 完成后检查实际 URL；click 还检查 anchor href/form action；
  - 对最终失败/Panel error 错误路径先按新网络事件判定 metadata 再返回 `Denied`。
- 这只承诺导航目标规则，不宣称阻止页面自身主动发起的网络出口；已写入错误/文档与限制说明。

## 8. 状态与取消（I-12 / I-13）

- `Browser::status()` 每次读取 backend `is_live()`（CDP connection dead flag / WebDriver live + driver running），dead 时返回 `Disconnected{product, reason}` 并写回；无高频轮询。
- CDP `Pending` 改为 std Mutex + `PendingCall` RAII：future drop/取消/超时自动移除 entry；`mark_dead` 一次性结算全部 waiter；迟到响应投递给已释放 slot 被安全丢弃；request id 单调不复用。
- 连接写失败/读循环关闭/断开统一 mark_dead；WebDriver `is_live` 同步 driver 存活。

## 9. 测试真实性（I-26）与回归避免

- `selection.rs` 使用 `EnvSnapshot` + 临时 PATH fixture（非可执行/悬空 symlink/可执行），并在无浏览器机器上也断言真实行为；不再依赖空库默认 `environment()` 或静默 SKIP。
- `acceptance.rs` 12 个真实浏览器测试 `#[ignore]` 默认不参与普通测试；显式 `--ignored` 时无浏览器/未设置变量会 `BLOCKED` 失败，而不是 SKIP 后 OK；环境由真实进程变量冻结。
- **I-07**：BrowserTabTool 描述改为共享项目持久 profile 的准确说明（切换产品会关闭当前浏览器且 live tabs 不迁移，profile/storage 留在磁盘），未伪造隔离。
- **I-14**：snapshot generation 语义保持原状（未在本次范围改）；已有 stale/ref 验收和测试继续通过。
- **I-15**：adopt_new_tabs 仍按当前机制；真实多 Tab 验收通过，无并发 Session 声明。
- **I-16**：子 Agent session_scope 未改（R3）。
- **I-18**：共享浏览器/项目 profile 默认未改（R3）。