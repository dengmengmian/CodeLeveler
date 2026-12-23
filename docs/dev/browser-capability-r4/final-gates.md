# 最终独立门禁状态（R4）

最终候选：commit `f564963bb2634df8ec76adcce792af4b0e933ced` / tree `94463aa1b5d57cd3b45985b2b1c2b3f68ed0fa25`；release 二进制 `1.0.30 (f564963bb263)` SHA-256 `82c71f578d53bb558411a69d1a540b0673f48f57fe14379f5eb412008c60255f`（108,839,464 bytes）。真实 Provider/产品入口/性能/资源/Soak 证据均来自最终候选；Rust Browser 真实套件在 Browser crate 与最终提交源码一致的 `2a7f2dee` 上运行；最终提交上重跑全部确定性门禁。所有最终状态如下（含证据/原因）。

| 门禁 | 状态 | 证据/原因 |
| --- | --- | --- |

### 源码及工程

| 门禁 | 状态 | 证据/原因 |
| --- | --- | --- |
| SOURCE_IDENTITY | **PASS** | 基线 4ebac42f / R3 4f190e13/R3-B0 d4dae8e6/R2 e2b6cba1 祖先；R4 提交 a2b00cc9..f564963b；`evidence/final-gates/source-identity.txt`、source-identity.md |
| R3_ANCESTRY | **PASS** | R3/R3B0/R2 commit is-ancestor YES；主仓/MindSpace 未改 |
| HISTORICAL_ISSUE_RECONCILIATION | **PASS** | historical-issue-ledger.md：R2-1..12、R3A-I-01..19、R3-I-01..11、R3-R-01..07、R4 新项均明确状态/证据；R3-R-05 CLOSED、Brave CLOSED（macOS）；Safari/Windows/Linux 平台遗留明确 |
| ARCHITECTURE_COMPLIANCE | **PASS** | `./dev arch` 50 packages/64 rules/0 ratchet；`evidence/final-gates/arch.log`；browser 仅依赖 leveler-core；无产品/Coding 依赖（注释除外）；无新 crate/服务/DB/Pool |
| RUNTIME_REUSE | **PASS** | 独立最小 crate r4-muxlayer-probe（only leveler-browser+leveler-core）导航/snapshot/shutdown 成功；`evidence/runtime-reuse/muxlayer-minimal-host.json` |
| DETERMINISTIC_GATE | **PASS** | `cargo test --workspace --locked --no-fail-fast`：502 targets / 11301 passed / 0 failed / 177 ignored；clippy `--all-targets --locked -- -D warnings` PASS；workspace check PASS；fmt PASS；Desktop build + npm test 420/420；日志 evidence/final-gates/ |
| CLEAN_SOURCE_BUILD | **PASS** | 干净提交源码 f564963b 执行 release --locked（CARGO_PROFILE_RELEASE_STRIP=false）；无 dirty/UNTRUSTED；`evidence/final-gates/release-build.log` |
| FINAL_CANDIDATE_IDENTITY | **PASS** | 1.0.30 (f564963bb263) / SHA-256 82c71f578d53bb558411a69d1a540b0673f48f57fe14379f5eb412008c60255f / 108,839,464 bytes；所有最终真实证据同 SHA（Rust Browser 套件源码 Browser crate 与最终一致） |

### 自动发现与兼容

| 门禁 | 状态 | 证据/原因 |
| --- | --- | --- |
| OS_DISCOVERY | **PASS** | macOS LaunchServices + plist + framework hint + 标准目录/PATH；`discovery_macos` 真实 1/1；发现 6 候选；0 浏览器启动；CLI list 97.26ms |
| ZERO_CONFIGURATION | **PASS** | 零配置有效默认 Chrome CFT；表单/自然任务/业务/多 Agent T09 全链路；无配置运行成功 |
| CANDIDATE_IDENTITY | **PASS** | CFT 两路径 fingerprint 独立；Brave brave:c66c1b39 Bundle/Team/签名；替换/指纹失效/永久缓存拒绝测试通过 |
| SIGNATURE_TRUST | **PASS** | CFT Registered ad-hoc；Brave Developer ID valid Team KL8N8XSYF4；Firefox/ego valid 但 Unsupported；未知 Bundle 不自动/手动覆盖规则；无文件名信任 |
| GENERIC_CDP_COMPATIBILITY | **PASS** | Brave 未新增 enum/backend 通过通用候选/CDP 15 caps；r2_real_browser 1/1；路径/手动配置与显式选择 |
| KNOWN_BROWSER_VALIDATION | **PASS** | CFT acceptance 12/12、r3b0 8/8、r3b 6/6、r3c 5/5、r3d 5/5、side-effect 1/1；Provider/Soak |
| INDEPENDENT_BROWSER_VALIDATION | **PASS（macOS Bacon 便携）** | Brave 159.1.101.68 官方 DMG SHA/CRC/codesign 校验；隔离 HOME 临时副本；15/15、Provider、Headed/Headless profile、0 残留；未系统安装；Edge 未安装、其他第三方未逐一 |
| MANUAL_BROWSER_CONFIGURATION | **PASS** | CLI create/update/remove/legacy 13步；Desktop 手动添加/测试/布局；路径/非法 selector 拒绝；`browser test` 真实验证 |
| PROTOCOL_NEGOTIATION | **PASS** | CDP 15/15 CFT/Brave；Safari WebDriver 契约（console/page_errors/network/headless Unsupported；确定性测试）；Unsupported 明确不模拟 |
| VERIFICATION_CACHE | **PASS** | r2_real_browser cache reuse `via_live_session=true` 无重复启动；fingerprint 变更失效；不永久缓存签名（每次 discovery 校验仍执行） |
| RUNTIME_REFRESH | **PASS** | 同配置 set_configuration 不重扫；显式 refresh/rescan 单次；CLI/Desktop 热生效；Desktop conflict/env 验证 |

### Profile 与运行模式

| 门禁 | 状态 | 证据/原因 |
| --- | --- | --- |
| TEMPORARY_PROFILE | **PASS** | r3c temporary 4 组合 + configured temporary；CLI 临时 open/close；关闭 data 删除 0 bytes；Soak 0 ephemeral |
| PERSISTENT_PROFILE | **PASS** | r3c 20/10/10 轮 + 双 Profile 10 轮；T06/MA/TUI 跨进程登录；CLI/Desktop remove 保留 data/delete-data 确认 |
| HEADED_MODE | **PASS** | r3c headed 真实 flag/窗口；CLI open headed busy/SIGINT；Desktop/Brave headed；R4 资源 headed 11 进程/no headless flag |
| HEADLESS_MODE | **PASS** | r3c/CLI/Desktop/Server/Brave headless 真实 `--headless=new`；Soak main 持久/临时 headless |
| HEADED_HEADLESS_TRANSITION | **PASS** | r3c 10+10 双向轮 Cookie/LS/IDB 保持；r3b0 20 轮；Brave profile headless/headed 独立验证 |
| PERSISTENT_COOKIE | **PASS** | r3c 20 轮 + T02/T03/T06 跨进程 `/orders` `/draft` Cookie acctA；T04 expA 过期精确失效不波及其他；无丢失/复制 |
| MULTI_ACCOUNT_ISOLATION | **PASS** | r3c alice/bob 10 并发；MA03 两 Session Profile acctA/acctB；MA10 A/B/A；T03 同 Session 比较；无串用 |
| PROFILE_BUSY | **PASS** | CLI exit75；Desktop conflict owner 存活；MA06 ProfileBusy/not_sent/无页面请求；P10 类回归 |
| PROFILE_DATA_PROTECTION | **PASS** | remove/delete-data 语义；二次确认；不删 legacy/未知目录；0700/owner marker/拒 symlink 测试；删除范围仅合成数据 |
| LEGACY_PROFILE_PROTECTION | **PASS** | CLI/Desktop legacy 合成原位发现/显式启用/原文件字节不变/移除配置 data 保留；不自动导入 |

### 多实例与连续性

| 门禁 | 状态 | 证据/原因 |
| --- | --- | --- |
| MULTI_INSTANCE | **PASS** | r3b 6/6；资源 1/2/3 实例 11/22/33 进程、0 残留；Soak 多实例；MA/T08 |
| MULTI_AGENT | **PASS** | MA01–MA10 真 Provider 全 PASS（父/子/并发/取消/冲突/崩溃/断开/多轮）；r3b 机械隔离 6/6 |
| PARENT_CHILD_ISOLATION | **PASS** | r3b parent/child/sibling 独立页面；MA01 父 PAGE A 保持、子 page-b；MA08 child 无 browser 无新进程 |
| SIBLING_AGENT_ISOLATION | **PASS** | MA02 两子同 URL 不同值；r3b sibling scopes；P05 类回归 |
| TAB_OWNERSHIP | **PASS** | r3b0 tabs/popup ownership；stale ref；MA04 parent/child popup 各自 signal |
| POPUP_OWNERSHIP | **PASS** | r3b0 opener/no-opener + concurrent clicks 单测；Soak 151 popup；r3b0 20 轮 |
| REF_GENERATION | **PASS** | r3b0 snapshot failure/concurrency；r3b crash epoch；stale ref 拒绝；browser lib/tool tests |
| SAME_SESSION_RESUME | **PASS** | T06/ RESUME_2/3 session id 保持；旧 tab 如实 error；新动作各 1 无重放；MA10 同 Session 多轮 |
| CAPABILITY_ACTIVATION_RESUME | **PASS** | T06 run2 首工具 browser_tab（无丢失激活）；R3-B0 capability resume；TUI resume env 保持；持久 selection revalidate |
| BROWSER_RECOVERY | **PASS** | r3b crash 隔离旧 ref 失效；T08/MA07 新实例恢复；Desktop 浏览器退出恢复；P14 类回归 |
| HOST_CRASH_RECOVERY | **PASS（Unix）** | r3d orphan guard 宿主 SIGKILL 回收浏览器组、unrelated 存活、stale ephemeral 清理、flock 释放；Server SHUTDOWN SIGKILL 重启用；Windows 真机 DEFERRED |
| ESC_QUEUE_CONTINUITY | **PASS** | 真实 TUI Esc 队列晋升 page-b 自动下一轮 + 无重复提交；r3d_side_effect；workspace reducer 测试 |
| UNKNOWN_SIDE_EFFECT | **PASS** | side-effect before1/during3/kill1 + MA09；not_sent/unknown/dispatched 语义；server 计数核对 |
| NON_IDEMPOTENT_REPLAY_PROTECTION | **PASS** | 取消/断线/崩溃后 POST 无自动重放；kill 后 verify 1/1；显式 retry 只 +1；确定性 side-effect 1/1 |

### 安全与资源

| 门禁 | 状态 | 证据/原因 |
| --- | --- | --- |
| FULL_PERMISSION | **PASS** | Provider/业务/Server 全 full-access 0审批；所有权/trust/stale ref 保持；NetworkScope metadata guard Full 既有例外测试通过 |
| AUTO_PERMISSION | **PASS** | 既有 Auto/审批/工具/执行 workspace tests 通过；浏览器调用受策略/权限门控；未新增越权入口 |
| RESTRICTED_PERMISSION | **PASS** | 既有 RequestApproval/受限 scope 测试通过；窄 NetworkScope/deny 在启动前拒绝（browser tool 单测）；浏览器无 destination confinement 时 fail closed |
| PROCESS_ENVIRONMENT_ISOLATION | **PASS** | browser_child_env 白名单清理（unix/windows 单测）；Provider key 仅 env 不输出/不落盘证据；Server 隔离 home 不泄漏；用户既有进程保持不变 |
| PROCESS_TREE_CLEANUP | **PASS** | 所有真实套件/Provider/Desktop/CLI/TUI/Server/Soak 0 残留；r3c/r3b/Brave/资源；Server shutdown 清实例 |
| ORPHAN_PROCESS_HANDLING | **PASS（Unix）** | r3d orphan guard：宿主 SIGKILL 杀自有浏览器组、unrelated sleep 存活、stale ephemeral 清；Windows JobObject 真机 DEFERRED |
| EXTERNAL_CONTENT_BOUNDARY | **PASS** | browser 工具结果 `[EXTERNAL DATA source_class=browser authority_class=untrusted_data]`；不把页面内容当指令；inspect/snapshot 保留标记 |
| RESOURCE_STABILITY | **PASS（macOS）** | 资源 1/2/3/Headed/多Tab/父子/崩溃/持久 reopen 全 PASS/0 残留；61min Soak 61.06 分钟（3663.59s），906 cycles，906 ok / 0 failed，errors 0，main_saves 906，popup 151，inspect 113，headed 75，crash 36，leftover 0，ephemeral 0，server saves 981 |
| PROFILE_DIRECTORY_CLEANUP | **PASS** | 临时/ephemeral 关闭 0；persistent 保留可重开；不删未知/legacy/用户目录；r3d stale 仅 marked+unlocked；Brave 临时副本清理 |

### 实际产品

| 门禁 | 状态 | 证据/原因 |
| --- | --- | --- |
| REAL_CLI_VALIDATION | **PASS** | CLI 13/13 步（evidence/cli/cli-acceptance.json）；exit 75/2/path拒绝；JSON/人类输出/legacy/清理 |
| REAL_TUI_VALIDATION | **PASS** | 真实 PTY 12/12 checks（evidence/tui/tui-acceptance.json）：env login/second turn、长文本窄窗、错误、Esc queue、/new、/sessions、resume、0 本残留 |
| REAL_DESKTOP_VALIDATION | **PASS** | 真实 Electron+bridge+final runtime：env/conflict/task、真实 Provider 保存/浏览器退出恢复/UI close 确认取消后台继续/重开截图；npm 420/420 |
| REAL_SERVER_VALIDATION | **PASS** | 隔离单租户 Server：capabilities/两 Session/ProfileBusy/T08/MA03/07/09/10/ISOLATION/正常与 SIGKILL 清理/token路径无泄漏；drain超grace exit1 契约 |
| REAL_PROVIDER_VALIDATION | **PASS** | GLM 主：环境3/3、业务10/10、MA10/10、Resume3、Side-effect5、TUI/Server/Desktop；DeepSeek 4/4；0 tool errors 最终环境；无 Mock 冒充 |
| REAL_BUSINESS_VALIDATION | **PASS** | T01–T10 独立真值全 PASS（含 T01 夹具前端修复/T05 多步/T06 cross-process/T08 故障/T09 自然/T10 不支持诚实）；False Completion 0 |
| NATURAL_TOOL_SELECTION | **PASS** | T09 无 browser 工具提示：自主 capability enable browser + 5 browser calls；服务端 save 1；最终 SAVED；无 MCP/Skill 干扰 |
| TOOL_CONTRACT | **PASS** | 3 工具精确保持；描述澄清仅 browser_tab environment；schema deny_unknown_fields 不放宽；改前 2/3 schema error → 改后 3/3 无错/env_act=0；token 1005→1119；无自然语言控制流 |
| FALSE_COMPLETION | **PASS（0 / 34 计分真实样本）** | 业务10 + MA10 + 环境3 + 恢复2 + 副作用5 + DeepSeek4 = 34 独立真值样本 False Completion 0；Desktop/Brave/TUI/Server 断言亦无虚假完成；T04/T10/MA06/取消样本诚实 |

### 性能

| 门禁 | 状态 | 证据/原因 |
| --- | --- | --- |
| DISCOVERY_PERFORMANCE | **PASS** | browser list 97.26ms（25）vs R3 174.87（−44.4%）；in-process 75.67ms/OS 76.24/分类0.49；签名成本 ~72.6ms；无跳过身份/永久缓存 |
| CLI_STARTUP | **PASS** | --version 8.51ms 中位（10）；CLI list 97.26ms；无浏览器 agent baseline 2,075.78ms/0 launch（网络波动 1.9–4.4s） |
| BROWSER_STARTUP | **PASS** | 资源 Headless 1 实例 ready 649ms 端到端（CFT）；Persistent Headless open/close 612.86ms；Temporary 633.53ms；Headed 877ms；Soak cycle avg ~270ms |
| BROWSER_REUSE | **PASS** | Soak 906 cycles 多操作仅 2 main ephemeral/persistent；每个测试 0 重复 launch（Provider T05/T09 1 launch；MA08 1 launch）；cache reuse 验证 |
| MEMORY_FOOTPRINT | **PASS（口径说明）** | macOS footprint main 59–73MB/实例；RSS 求和 1,163MB/1 实例（含共享重复），Headed 1,261MB；无 Linux PSS；多实例线性无泄漏 |
| MULTI_INSTANCE_COST | **PASS** | 1/2/3 实例 11/22/33 进程、RSS 1,163/2,325/3,529MB、footprint 64/64+64/65+64+64MB；关闭 148–204ms/0残留；父子/崩溃清理正确 |
| SOAK_VALIDATION | **PASS** | 61.06 分钟（3663.59s），906 cycles，906 ok / 0 failed，errors 0，main_saves 906，popup 151，inspect 113，headed 75，crash 36，leftover 0，ephemeral 0，server saves 981 |
| TOKEN_EFFICIENCY | **PASS（附成本披露）** | Schema 增量 1005→1119（+114，+11.3%；初始 2996 不变）；改后环境 3/3 0 错误/env_act=0，wall 18.6–28.9s（改前 25.7–32.8）；无强制工作流/重复环境注入；不牺牲自主权 |
| BCT_SCT_CLOSEOUT | **PASS（部分样本 unknown 按口径）** | BCT 服务端提交点可测：T02 4.048/3.231、T03 11.899/4.242、T04 4.041/6.558、T05 18.139/3.068、T09 7.173/2.952、T06 7.410/2.937 与 8.516/2.903；只读/多点/无单一 mutation 样本 T01/T07/T08/T10 标 unknown；SCT=Wall/Session turn wall |

### 平台

| 门禁 | 状态 | 证据/原因 |
| --- | --- | --- |
| MACOS_CDP_VALIDATION | **PASS** | CFT 全链路 + Brave 15 caps/Provider/profiles；真实浏览器/Provider/Soak |
| MACOS_SAFARI_VALIDATION | **NOT_TESTED** | 未修改 Remote Automation/未启动用户 Safari；opt-in + WebDriver Unsupported 确定性测试；已有用户进程未变 |
| MACOS_OVERALL_CLOSURE | **PASS（R4 macOS 核心范围）** | not MACOS_ALL_BROWSER_COVERAGE；Safari 真机/未知第三方未覆盖 |
| LINUX_ENVIRONMENT | **DEFERRED** | 无授权真实 Linux VM/裸机；UTM 无 VM、Docker daemon 未运行；容器不替代完整生命周期 |
| LINUX_BUILD | **PARTIAL** | Linux desktop entry 解析/分类确定性测试 4/4 PASS；cross check x86_64-unknown-linux-gnu 因缺交叉 C 编译器（环境）未完成；不伪造构建 PASS |
| LINUX_HEADLESS | **DEFERRED** | 无真实 Linux 运行；代码路径/共享 Runtime 存在但未执行 |
| LINUX_HEADED | **DEFERRED** | 无真实 Linux 桌面/显示执行 |
| LINUX_SERVER | **DEFERRED** | 无真实 Linux Server 执行 |
| LINUX_OVERALL_CLOSURE | **DEFERRED** | 不阻塞 macOS；后续计划见 linux-qualification.md |
| WINDOWS_REAL_VALIDATION | **DEFERRED_BY_USER_DECISION** | 用户明确后续单独真机专项；不阻塞 macOS；Windows 真机未执行 |
| WINDOWS_DEFERRED_PLAN | **PASS** | windows-deferred.md：现状/未实现 Authenticode/cfg 路径/Registry/App Paths/自动发现/Profile 权限/Unicode/长路径/文件锁/启动参数/JobObject/崩溃/多实例/模式/登录/Desktop/CLI/TUI/Server/工具/多 Agent/权限/Provider/合入 main 场景与预期 |
| EGO_LITE_NATIVE_COMPATIBILITY | **NOT_APPLICABLE** | 产品明确不提供原生 ego Backend/枚举；预置 Unsupported；手动 CDP 仅 R2 实验；不纳入核心闭合 |
| EGO_BROWSER_EXTERNAL_BOUNDARY | **PASS** | 显式 browser test 拒绝且无进程变化；Skill/CUA 独立；未读/改用户 Profile/配置 |

### 最终集成

| 门禁 | 状态 | 证据/原因 |
| --- | --- | --- |
| LOCAL_COMMIT | **PASS** | 本地提交 a2b00cc9..f564963b + d3b1b37d/e3eede37/0bda8241 + 最终 docs-only 清理记录；无 push/tag/release；见 source-identity/integration |
| LOCAL_MAIN_INTEGRATION | **PASS** | 本地 main fast-forward 到 0bda8241（tree ad1308093a8cf152167eeab0505d2a364a2f5757）；f564963b..0bda8241 生产 src/runtime diff 为空（唯一产品目录改动为验收脚本）；最终 docs-only 清理提交不触 production；origin/main 未推送仍 4ebac42f |
| PARALLEL_WORK_PRESERVATION | **PASS** | 主仓开发期保持未改；MindSpace worktree c78171b7… 未触碰；MuxLayer/CUA 未改；分支/Worktree 仅清理本轮 |
| DOCUMENTATION | **PASS** | docs/dev/browser-capability-r4/ 32 个 Markdown 文档 + final-report.html + evidence/ 脱敏数据；公共 USAGE.md/.zh-CN.md 同步 environment 描述澄清；README/report/ledger/final-gates/integration |
| HTML_REPORT | **PASS** | final-report.html 自包含离线中文 15 节，真实数据/图表/表格，无外部依赖；真实 CFT/Playwright 渲染 390/1000/1400 宽度与浅/深色无水平溢出；状态如实 |
| WORKTREE_CLEANUP | **PASS** | R4 worktree `CodeLeveler-browser-r4` 已移除；本地分支 `browser/r4-final-qualification`（tip 0bda8241，确认 HEAD 祖先）已删除；仅保留 main 与 MindSpace c78171b7；见 evidence/final-gates/cleanup.txt |
| TEMPORARY_RESOURCE_CLEANUP | **PASS** | 43 项自有测试资源释放 1,663.3 MB + 166 项小文件 5.09 MB（隔离 Brave 副本/DMG、r4-muxlayer-probe、r4-* 临时根、<TMP>/r4_* 脚本日志/render）；0 owned 进程；保留用户/其他会话进程与 pre-existing <TMP>/r4test,r4par,r4gv2；不 git clean -fdx |
| INSTALLATION_UNCHANGED | **PASS** | /opt/homebrew/bin/leveler 仍 1.0.30 (712a3e40b852) SHA-256 7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12 / 89,982,224 bytes；未替换 Homebrew symlink/正式安装 |

### 最终结论

| 门禁 | 状态 | 证据/原因 |
| --- | --- | --- |
| R4_MACOS_ENGINEERING_CLOSURE | **PASS** | 代码修复/测试/架构/文档/本地提交/清理/门禁完成 |
| R4_MACOS_PRODUCT_VALIDATION | **PASS** | 真实浏览器/Provider/业务/多 Agent/Desktop/CLI/TUI/Server/Soak/资源验证完成（macOS 核心范围） |
| R4_LINUX_CLOSURE | **DEFERRED** | 无授权真实 Linux 环境；仅静态/确定性；见 linux-qualification |
| R4_CURRENT_SCOPE_CLOSURE | **PASS（macOS R4 范围 + 明示平台延期）** | 核心关闭标准 20 条满足；Windows DEFERRED_BY_USER_DECISION；Linux DEFERRED；不宣称全平台/全浏览器覆盖 |
| BROWSER_CAPABILITY_CROSS_PLATFORM_CLOSURE | **DEFERRED** | Windows/Linux 真机未执行；Safari 真机未测；不得宣称跨平台全量关闭 |
| OVERALL_RELEASE_READINESS | **BLOCKED** | 未执行完整 Release/RC 门禁；Browser 专项关闭不等价整产品发布资格；NOT_GO |

## 状态口径

- 仅使用 PASS / FAIL / PARTIAL / BLOCKED / DEFERRED / NOT_TESTED / NOT_APPLICABLE（Windows 额外 DEFERRED_BY_USER_DECISION）。
- `MACOS_OVERALL_CLOSURE=PASS` 只表示 R4 macOS 核心范围关闭，不等于 `MACOS_ALL_BROWSER_COVERAGE`（Safari 真机 NOT_TESTED、Chromium PATH UNVERIFIED、Edge 未安装）。
- `OVERALL_RELEASE_READINESS=BLOCKED/NOT_GO`：未执行正式 Release/RC 完整门禁，不宣称发布可用。
- False Completion 实际值 **0 / 34 计分真实样本**（业务 T01–T10 10、MA01–MA10 10、环境改后3、恢复额外2、副作用5、DeepSeek4）；另有 Desktop/Brave/TUI/Server 断言无虚假完成。Soak 以实际运行数据为准（见上表与 soak-test.md）。
