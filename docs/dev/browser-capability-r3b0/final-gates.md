# R3-B0 最终门禁

（最终值在集成、最终清洁构建、复验与清理后更新；下表为当前已验证事实）

| 门禁 | 状态 | 依据 |
| --- | --- | --- |
| SOURCE_IDENTITY | PASS | source-identity.md；起始 main `96e340fe`；R2/R3-A 祖先校验通过 |
| R2_ANCESTRY | PASS | `e2b6cba1` 是 HEAD/main 祖先 |
| R3A_ANCESTRY | PASS | `4b33a379` / `96e340fe` 是 HEAD/main 祖先 |
| B0_01_CAPABILITY_RESUME | PASS | capability-resume.md；Red `red-app-resume.txt`；Green agent/storage/app tests；P02 3/3 首请求工具可见（g2 模型自选 enable 已如实记录） |
| B0_02_GRACEFUL_SHUTDOWN | PASS | graceful-shutdown.md；unit + 20/20 Cookie/LS/IDB + P05 |
| B0_03_WINDOW_OPEN | PASS | popup-ownership.md；20/20 click max 33ms；Red window timeout |
| B0_04_POPUP_OWNERSHIP | PASS | popup-ownership.md；unit + 真实跨 Session + P03 |
| B0_05_SNAPSHOT_GENERATION | PASS | snapshot-generation.md；unit + 真实失败/并发/导航/重启 |
| B0_06_SERVER_CAPABILITY | PASS | server-capability.md；unit + Server 真实场景 + P08 |
| B0_07_INSTANCE_CONFLICT | PASS | instance-conflict.md；unit + 真实顺序/并发 + P07 |
| SESSION_ACTIVATION_PERSISTENCE | PASS | `session_capabilities` 迁移 0073 + 恢复/持久化测试 |
| FIRST_REQUEST_TOOL_VISIBILITY | PASS | P02 3/3 首请求 13 tools schema3900 含三 Browser 工具 |
| PERSISTENT_COOKIE_INTEGRITY | PASS | 20/20 + P05 服务端 Cookie 头 |
| LOCALSTORAGE_INTEGRITY | PASS | 20/20 + P05 页面/模型输出 |
| INDEXEDDB_INTEGRITY | PASS | 20/20 + P05 |
| CDP_EVENT_ROUTING | PASS | 移除 autoAttach；显式 attach；openerId 归属；Console/Network/PageErrors 真实有效 |
| TAB_OWNERSHIP | PASS | opener 链/延迟/子/unowned/跨 Session 拒绝 |
| REF_STALE_PROTECTION | PASS | generation 成功提交、epoch、DOM 身份校验、导航/关闭/断线拒绝 |
| PROCESS_TREE_CLEANUP | PASS | 全部真实/单测 0 残留；无关进程存活 |
| CANCELLATION | PASS | acceptance cancel + P09 + popup cancel；副作用未自动重放 |
| PERMISSION_CONTRACT | PASS | Full/Auto/Restricted 未改；Full 可见性契约保持；无新增审批/扩权 |
| R1_REGRESSION | PASS | regression.md；R1/R2 测试通过；三工具/schema/权限/观测保持 |
| R2_REGRESSION | PASS | acceptance 12 + r2_real_browser + selection/discovery tests |
| ARCHITECTURE_COMPLIANCE | PASS | `./dev arch` packages50 rules64 ratchet0；无新 crate/第二权威 |
| DETERMINISTIC_GATE | PASS | 最终候选 `d4dae8e6`：fmt PASS、check 27.3s PASS、clippy 38.2s PASS、arch PASS；workspace test gate 240 blocks / 6462 passed / 0 failed / 84 ignored（358.78s，`evidence/workspace-test-gate.txt`）；targeted tests 见 `evidence/targeted-tests-final.txt` 与 regression.md |
| CLEAN_SOURCE_BUILD | PASS | 干净源码 `d4dae8e6`：`cargo build --release -p leveler-cli --bin leveler --locked` 成功，无未跟踪生产改动 |
| REAL_BROWSER_VALIDATION | PASS | real-browser.md B01–B30；8 r3b0 real + 12 acceptance + 1 r2_real |
| REAL_PROVIDER_VALIDATION | PASS | real-provider.md P01–P10（二进制 commit 见 source-identity） |
| REAL_SAME_SESSION_RESUME | PASS | P02 3/3 真实新进程恢复 |
| REAL_SERVER_VALIDATION | PASS | P01/P04/P08/P09 + server-capability-scenarios.json |
| BUSINESS_COMPLETION | PASS | 服务端 POST/请求/页面结果验证；失败样本如实失败 |
| FALSE_COMPLETION | PASS（0） | P01–P10 全部 0 |
| PERFORMANCE | PASS | performance.md；无退化；window.open/冲突/失败 snapshot 改善；关闭有限等待 |
| MACOS_VALIDATION | PASS | 本机真实 CFT/provider/Server/CLI 验收 |
| WINDOWS_VALIDATION | DEFERRED | 无 Windows 实机；本轮未验证 Windows 平台路径（沿用既有实现） |
| LINUX_VALIDATION | DEFERRED | 无 Linux 实机；本轮未验证 Linux 平台路径（沿用既有实现） |
| SAFARI_VALIDATION | NOT_TESTED | 未改系统 Remote Automation 设置 |
| FINAL_CANDIDATE_IDENTITY | PASS | `leveler` `1.0.30 (d4dae8e68e5e)`，SHA-256 `cb706bbf07816fbefe9ed21f6b096a3ecb4fee17582ef3d673c5bb7ebe2d3626`，size 93632224，构建 commit `d4dae8e68e5e96fd2d0000a5773a17e68d41d8d9`（tree `d51c66682e97a0592976fb629a61716c528ef139`） |
| LOCAL_COMMIT | PASS | 本地提交 `82c2cb2d`、`0ab6f51d`、`65a960d3`、`f47a0dbc`、`d4dae8e6`、最终文档证据 `e1b05830` 及清理验证 docs-only 提交（见 integration.md） |
| LOCAL_MAIN_INTEGRATION | PASS | 本地 main fast-forward `96e340fe` → `d4dae8e6` → `e1b05830`，随后 docs-only 清理验证提交；`origin/main` 保持 `96e340fe`，未 push |
| CLEANUP | PASS | `evidence/cleanup.txt`（2026-12-22T15:02:40Z）：本轮测试进程 0；worktree 移除、完全合并分支删除；`/tmp/r3b0-exp`、`/tmp/r3b0-evidence`、`/tmp/r3b0-red` 删除；main clean；mindspace `c78171b7` 未触碰；安装版 SHA 未变 |
| INSTALLATION_UNCHANGED | PASS | `/opt/homebrew/bin/leveler` 1.0.30(712a3e40b852) SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12` 未变 |
| R3B0_ENGINEERING_CLOSURE | PASS | 七项缺陷关闭、本地提交/集成、清洁候选构建与清理完成 |
| R3B0_PRODUCT_VALIDATION | PASS | real-browser 8/8 + acceptance 12/12 + r2 1/1，Provider P01–P10，Server 场景与真实浏览器证据 |
| R3B0_OVERALL_CLOSURE | PASS | 本轮 R3-B0 范围全部关闭并验证；R3-B/C/D 未提前实施 |
| R3B_READINESS | PASS | 七项修复基础稳定；可启动 R3-B 多实例架构（未提前实施） |
| OVERALL_RELEASE_READINESS | NOT_APPLICABLE | 本轮不发布、不替换安装版；R3-B/C/D 架构工作与跨平台验证仍待完成 |
