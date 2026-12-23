# 最终独立状态门禁

最终候选：产品 commit `4f190e137acaae76550cbbad50d134e9fb16ee04` / tree `95dda44e4e20e394cc5eb52f60a930dd2ff9aa61`；release 二进制 `1.0.30 (4f190e137aca)` SHA-256 `a629b4da4b06765a731be59038174d8900827c151a441aafce3a43ef1b1396dc`。以下所有真实 Provider/Desktop/CLI/TUI/性能证据均来自该 SHA；Rust 真实验收/确定性测试来自同提交源码。状态最终值以本表为准。

## 源码身份

| 门禁 | 状态 | 证据/原因 |
| --- | --- | --- |
| SOURCE_IDENTITY | PASS | [source-identity.md](source-identity.md)；`evidence/final-gates/binary-identity.json`、`source-identity.txt` |
| R2_ANCESTRY | PASS | `git merge-base --is-ancestor e2b6cba1 / 082829c7 HEAD` 均 YES |
| R3A_ANCESTRY | PASS | `4b33a379`、`96e340fe` 均 YES |
| R3B0_ANCESTRY | PASS | `d4dae8e6…` YES；R3-B0 8/8 真实回归 + 20 轮 Cookie 通过 |
| PARALLEL_WORK_PRESERVATION | PASS | 主仓开发期未改；MindSpace worktree 保持 `c78171b7…`；未触碰 MuxLayer/其他 worktree |

## R3-B

| 门禁 | 状态 | 证据 |
| --- | --- | --- |
| MULTI_INSTANCE | PASS | r3b 6/6；P03 2 实例；R38 2 实例；性能 1/2/3 实例 |
| BROWSER_SESSION_OWNERSHIP | PASS | [ownership.md](ownership.md)；r3b；side-effect/session 测试 |
| AGENT_SCOPE_ISOLATION | PASS | `ToolContext.browser_scope` + `with_agent_id`；P04/P05 |
| PARENT_CHILD_ISOLATION | PASS | r3b parent/child/sibling + P04（父 PAGE A 未被 child B 覆盖） |
| SIBLING_AGENT_ISOLATION | PASS | P05 两子并发 page-a/page-b 独立保存；sub_activity 交错 |
| TAB_OWNERSHIP | PASS | r3b0 popup ownership/no-opener；`concurrent_clicks_return_each_openers_popup` |
| REF_GENERATION_INTEGRITY | PASS | r3b crash epoch；r3b0 snapshot failure；112 lib tests |
| PROFILE_EXCLUSIVE_OWNERSHIP | PASS | r3b persistent exclusive；r3c manual；P10；Desktop conflict；r3d cross-process |
| CONCURRENT_STARTUP | PASS | `r3b_concurrent_first_calls_create_one_instance_per_scope`；P02/P17 1 launch |
| CANCELLATION_ISOLATION | PASS | side-effect real test；P12 取消后浏览器保持、后续消息成功 |
| LAZY_BROWSER_CREATION | PASS | `r3b_unused_session_creates_no_profile_or_process`；无 Browser Agent 0 launch |
| R3B_CLOSURE | PASS | 以上全部通过 |

## R3-C

| 门禁 | 状态 | 证据 |
| --- | --- | --- |
| TEMPORARY_PROFILE | PASS | r3c four modes/configured temporary；ephemeral 清理；性能关闭后 0 bytes |
| PERSISTENT_PROFILE | PASS | r3c 20/10/10 + 10 轮；P06–P09/P20 |
| PROFILE_CONFIGURATION | PASS | `profiles.toml` Host 权威；CLI/Desktop 增删改查；hot-sync host config |
| PROFILE_IDENTITY | PASS | 稳定 `prof_` id 与显示名分离；Desktop rename id 不变；CLI update id 不变 |
| PROFILE_COMPATIBILITY | PASS | 绑定/通道/降级/升级 observer；[profile-compatibility.md](profile-compatibility.md) |
| PROFILE_DATA_ISOLATION | PASS | r3c 双 Profile 10 轮；P03/P09/R38 |
| PROFILE_BUSY | PASS | P10；r3b/r3c/r3d；Desktop conflict exit 75 |
| CROSS_PROCESS_LOCKING | PASS | r3d SIGKILL 锁释放；P10 CLI/CLI；Desktop/CLI conflict |
| LEGACY_PROFILE_PROTECTION | PASS | CLI enable-legacy 原位；Desktop legacy fixture 启用/移除原文件不变；无自动导入/复制 |
| PROFILE_REMOVE | PASS | CLI/Desktop remove 保留 data；默认回退 |
| PROFILE_DATA_DELETE | PASS | CLI --confirm 必需/保留配置；Desktop 二次确认/取消/确认；不删 legacy |
| TEMPORARY_HEADLESS | PASS | r3c four modes（真实 `--headless=new`，清理） |
| TEMPORARY_HEADED | PASS | r3c four modes（真实 headed flag/窗口，清理） |
| PERSISTENT_HEADLESS | PASS | r3c four modes；P06/P07/P18/P19/P20 |
| PERSISTENT_HEADED | PASS | r3c four modes；P08；Desktop/CLI headed open |
| HEADED_TO_HEADLESS | PASS | r3c 10 轮；P08 main 命令 flag + acctA/p08marker |
| HEADLESS_TO_HEADED | PASS | r3c 10 轮 |
| PERSISTENT_COOKIE | PASS | r3c 20 轮 + r3b0 20 轮；P07 `/who` Cookie acctA |
| LOCALSTORAGE | PASS | r3c verify_who LS marker；P07/P08 页面 LS |
| INDEXEDDB | PASS | r3c IDB marker（snapshot_until 等待写入）；P07/P08 页面 IDB |
| MULTI_ACCOUNT_ISOLATION | PASS | r3c alice/bob 10 轮；P09 A/B/A/B；R38 acctA/acctB |
| DESKTOP_PROFILE_MANAGEMENT | PASS | Electron acceptance 全流程 + 4 截图；npm test 420/420 |
| CLI_PROFILE_MANAGEMENT | PASS | CLI 11 步验收（`evidence/cli/cli-acceptance.json`）；help 完整 |
| TUI_INTEGRATION | PASS | 真实 PTY + 真实 Provider 任务（`evidence/tui/`）；不新增大面板；工具错误/outcome 走现有工具行；无重复环境输出；Esc/工具测试在 workspace gate |
| R3C_CLOSURE | PASS | 以上全部通过 |

## R3-D

| 门禁 | 状态 | 证据 |
| --- | --- | --- |
| SESSION_ACTIVATION_RESUME | PASS | R3-B0 持久化激活测试 + P11 run2 首工具无 enable |
| SAME_SESSION_CONTINUITY | PASS | P02/P17 两轮 1 launch；P20 长任务单 launch；r3b reuse |
| ENVIRONMENT_SELECTION_RECOVERY | PASS | `r3d_session_environment_selection...`；durable selection JSON；不静默回落 |
| BROWSER_CONNECTION_LOST | PASS | r3b crash isolated；P13 断线不确定结果；`is_live` 检测退出 |
| BROWSER_RESTART | PASS | r3b crash restart/epoch；P14 用户关闭后重启继续 |
| HOST_SHUTDOWN | PASS | 所有真实套件/Provider/Desktop/CLI 0 残留；r3b0 graceful 20 轮 |
| HOST_CRASH_RECOVERY | PASS（Unix） | r3d orphan guard SIGKILL 宿主回收浏览器组 + stale ephemeral 清理 + flock 释放；Windows 真机归 R4 |
| ORPHAN_PROCESS_HANDLING | PASS（Unix） | r3d orphan test：unrelated sleep 存活、0 孤儿；Windows 使用既有 JobObject（DEFERRED 真机） |
| DESKTOP_DAEMON_LIFECYCLE | PASS | Desktop bridge 始终 shutdown；UI 重开状态保持；daemon idle 策略沿用、不新增常驻服务 |
| SERVER_SESSION_ISOLATION | PASS | R38 两并发 Session 分离（Cookie/实例）；Server 单租户文档 |
| SERVER_RECONNECT | PASS | P17 SSE 断开后重连继续同 Session；workspace Server SSE/事件测试 |
| ESC_QUEUE_CONTINUITY | PASS | P12 cancel 后新消息成功；TUI reducer Esc `start_next:true` 晋升测试；workspace gate |
| UNKNOWN_SIDE_EFFECT | PASS | side-effect 真实测试 + P12/P13（`not_sent`/`unknown`、dispatched） |
| NON_IDEMPOTENT_REPLAY_PROTECTION | PASS | side-effect/P12/P13：mutation/POST 保持 1，无自动重放 |
| R3D_CLOSURE | PASS | 以上全部通过（平台边界见 Windows/Linux DEFERRED） |

## R3-E

| 门禁 | 状态 | 证据 |
| --- | --- | --- |
| REAL_BROWSER_VALIDATION | PASS | R01–R46 矩阵（[real-browser.md](real-browser.md)）；最终候选真实 CFT 套件 6+5+5+1+1+8 |
| REAL_HEADED_VALIDATION | PASS | r3c four modes headed / 10 轮双向；P08 headed；Desktop/CLI headed open；性能 headed |
| REAL_HEADLESS_VALIDATION | PASS | r3c four modes headless / 20+10+10；P01/P06/P07/P09/P20 |
| REAL_MULTI_PROFILE_VALIDATION | PASS | r3c 双 Profile 10 轮；P03/P09；性能 2/3 并发 Profile |
| REAL_MULTI_AGENT_VALIDATION | PASS | P04/P05 真实 Provider 父子/两子；r3b 机械隔离 |
| REAL_PROVIDER_VALIDATION | PASS | P01–P20 + R38 全部执行/PASS，同一二进制；**False Completion = 0** |
| REAL_DESKTOP_VALIDATION | PASS | `r3-browser-environments` + `r3-browser-conflict`（PASS）+ 4 截图 |
| REAL_CLI_TUI_VALIDATION | PASS | CLI 11 步；真实 PTY TUI 表单任务；见 [cli-tui-validation.md](cli-tui-validation.md) |
| REAL_SERVER_VALIDATION | PASS | P02/P12/P13/P14/P17/R38；[server-validation.md](server-validation.md) |
| R1_REGRESSION | PASS | `acceptance`/selection/权限/工具契约在 workspace gate；r3d unrelated 进程安全；无回归 |
| R2_REGRESSION | PASS | `r2_real_browser` 1/1 + `r2_discovery`/`r2_selection`/Desktop R2 功能；`regression.md` |
| R3B0_REGRESSION | PASS | `r3b0_real_browser` 8/8（20 轮 Cookie/popup/snapshot/conflict/performance/open candidate） |
| PERMISSION_CONTRACT | PASS | 未改通用权限/审批；Full 0 审批（Provider 全部 full-access 无 ASK）；Auto/Restricted 既有测试在 workspace gate；ProfileBusy/不可用按真实错误返回，不新增越权 |
| PROCESS_ENVIRONMENT_ISOLATION | PASS | 浏览器子进程沿用 `browser_child_env` 清理；测试/Provider 均隔离 HOME/LEVELER_HOME；r3d unrelated sleep 存活；API key 仅 env |
| RESOURCE_CLEANUP | PASS | 所有真实套件/脚本 0 Chrome/Server 残留；临时 Profile 清理；persistent 保留；desktop node_modules 链接移除 |
| ARCHITECTURE_COMPLIANCE | PASS | `./dev arch` PASS（50 packages/64 rules/0 ratchet）；[architecture.md](architecture.md)；无新 crate/常驻服务/DB |
| TOOL_SCHEMA_COMPATIBILITY | PASS | 仍 3 工具；`environment` 可选且路径拒绝；schema 严格拒绝未知字段；browser_surface 4 / schema_contract 3 / surface_contract 9 通过 |
| PERFORMANCE | PASS | 见 [performance.md](performance.md)：启动/发现/Profile/Headed/并发/关闭/磁盘/进程内存；0 残留 |
| TOKEN_EFFICIENCY | PASS | Schema +101 tokens（904→1005）；真实 Provider tokens/wall 记录完整；P20 长任务 1 launch；无强制流程/重复环境注入 |
| BUSINESS_COMPLETION | PASS | 全部真实任务以服务端请求/保存/账户状态/页面证据验证（P01–P20、R38） |
| FALSE_COMPLETION | PASS（实际计数 **0**） | 21 个真实 Provider 样本，业务失败/冲突样本准确报告；无虚假成功声明 |
| DETERMINISTIC_GATE | PASS | `env -u NODE_OPTIONS cargo test --workspace --locked --no-fail-fast`：499 targets / **11,299 passed / 0 failed / 174 ignored**（`evidence/final-gates/workspace-tests.log`）；`cargo check --workspace --locked` PASS；`cargo clippy --workspace --all-targets --locked -- -D warnings` PASS（`clippy-workspace.log`）；`cargo fmt --all -- --check` PASS；`./dev arch` PASS（50 packages/64 rules）；Desktop `npm run build && npm test` 420/420（`desktop-tests.log`） |
| CLEAN_SOURCE_BUILD | PASS | 从干净产品 commit `4f190e13` 执行 `cargo build --release -p leveler-cli --bin leveler --locked`；无 dirty/UNTRUSTED |
| FINAL_CANDIDATE_IDENTITY | PASS | `1.0.30 (4f190e137aca)` / `a629b4da…`；所有真实验收同 SHA |
| MACOS_VALIDATION | PASS | 本表全部 macOS 验收 |
| WINDOWS_VALIDATION | DEFERRED | 无真机；Windows 依赖既有 JobObject；R4 范围 |
| LINUX_VALIDATION | DEFERRED | 无真机运行；Linux Headed 无 DISPLAY 返回 Unsupported 单测；R4 范围 |
| SAFARI_VALIDATION | NOT_TESTED | 保留 Safari opt-in/WebDriver 契约；未改用户 Safari 设置；仅 Headed 能力校验；R4 真机覆盖 |
| LOCAL_COMMIT | PASS | 4 个产品提交（`952a0aac`/`21d82a97`/`ec61cb2c`/`4f190e13`）+ `2e7ad4dd` docs/evidence 提交 + 清理记录 docs commit；均本地，未 push |
| LOCAL_MAIN_INTEGRATION | PASS | 本地 main `52b13935` → fast-forward `2e7ad4dd`（main tree `048d4cdb…`）；含全部产品提交与 docs/evidence；后续仅 docs-only 清理记录；无 push/tag/release；见 [integration.md](integration.md) |
| WORKTREE_CLEANUP | PASS | 开发 worktree 与 clean-build worktree 已移除；临时分支已删除；`node_modules` 链接/临时脚本清理；0 Chrome/Server 进程；见 [integration.md](integration.md) 与 `evidence/final-gates/cleanup.txt` |
| INSTALLATION_UNCHANGED | PASS | `/opt/homebrew/bin/leveler` 仍 `1.0.30 (712a3e40b852)` SHA-256 `746674…`；未替换 Homebrew symlink/正式安装 |
| R3E_CLOSURE | PASS | 以上最终候选综合验收通过（macOS；平台限制明确标注） |
| R3_ENGINEERING_CLOSURE | PASS | 实现、测试、安全边界、文档/证据、本地提交与清理完成 |
| R3_PRODUCT_VALIDATION | PASS（macOS） | 真实浏览器/多实例/多 Agent/登录/模式/Provider/Desktop/CLI/TUI/Server/性能/回归 |
| R3_OVERALL_CLOSURE | PASS（R3 范围） | R3-B/C/D/E macOS 目标关闭；不宣称全平台/正式发布 |
| R4_READINESS | PASS | 可开始 R4 跨平台最终验收（Windows/Linux/Safari/独立第三方与发布门禁） |
| OVERALL_RELEASE_READINESS | **PARTIAL（NOT_GO，仅 R3 macOS）** | macOS R3 门禁通过；Windows/Linux 真机、Safari、独立第三方产品、完整 release/RC 门禁未执行；不满足正式发布资格 |
