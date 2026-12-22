# Browser Capability R1-A — Reliability, Safety & Lifecycle

阶段：R1-A（Reliability, Safety & Lifecycle）
状态记录时间：2026-12-22 UTC

## 结论

R1-A 的产品代码已完成并本地提交：`27fca3fb5313539481cce680f7a264fc5114cd69`（tree `9d2c3fe4c16d2992e487ccb4a948ef4a64f974a3`）。真实 Chrome for Testing 12/12 验收通过；真实 Provider (`taotoken/glm-5.3-taotoken`) 任务 A–F 在候选 release 二进制上完成；负向测试、环境隔离、进程清理、权限边界和 TDD Red→Green 证据已记录。R1-A 暂不做完整系统自动发现（R1-B）与多 Session/Profile 重构（R3）。

R1-A 完成后按提示词要求，从含 R1-A 成果的最新本地 main 创建 R1-B 专项；本目录只记录 R1-A。

## 文档索引

| 文件 | 内容 |
| --- | --- |
| [report.md](report.md) | 总报告、范围、结果与限制 |
| [implementation.md](implementation.md) | 按问题 I-01…I-26 的实现说明 |
| [issue-resolution.md](issue-resolution.md) | R0 全部 30 个问题去向台账 |
| [validation.md](validation.md) | 门禁、测试与真实验收结论 |
| [real-browser.md](real-browser.md) | 真实 Chrome for Testing 验收 |
| [real-provider.md](real-provider.md) | 真实 Provider 任务 A–F 证据 |
| [performance.md](performance.md) | 前后性能与开销对比 |
| [integration.md](integration.md) | 本地提交、构建、main 集成与清理 |
| [evidence/](evidence/) | 脱敏测试/身份/性能/Provider 摘要证据 |

## 最终状态（R1-A）

| 门禁 | 状态 | 摘要 |
| --- | --- | --- |
| SOURCE_IDENTITY | PASS | canonical repo、base/tree、commit/tree、候选二进制 SHA-256 已记录 |
| DISCOVERY_TRUTHFULNESS | PASS（R1-A 静态范围） | 候选/基础可执行条件/未验证协议分层；非可执行/悬空链接/目录被拒绝；settings 不再宣称已验证 |
| STARTUP_FAILURE_HANDLING | PASS | 立即退出/仅版本程序 <2s 返回含 executable+exit+stderr；握手失败、超时、不可用、取消区分 |
| PROCESS_ENVIRONMENT_ISOLATION | PASS（原生/WebDriver） | `env_clear` + 最小白名单；测试随机标记不泄漏；CUA vendor 内部问题仅记录未改 vendor |
| PROCESS_TREE_CLEANUP | PASS（真实 CLI/库路径） | 失败/取消/关闭/重复关闭释放全部自有后代；无关进程存活；Drop 兜底；SIGKILL 平台限制已记录 |
| SESSION_SWITCH_PROTECTION | PASS | 其他 Session 持有 tab 时返回 Conflict；目标不可用不先销毁现有浏览器；完整多租户留 R3 |
| PERMISSION_CONTRACT | PASS | inspect risk=Network；Browser 只用 Full 级 `full_execution`；审批证据不扩大 tab/metadata 权限 |
| NETWORK_BOUNDARY | PASS（导航目标规则） | metadata 多编码/尾点/click/redirect 拒绝与非 Full 隔离；明确不是 OS/网络出口边界 |
| SESSION_LIVENESS | PASS | `status()` 观察真实 backend liveness；断线报 Disconnected；新 navigate 才重建 |
| CDP_CANCELLATION | PASS | pending RAII、取消/超时/断线结算、迟到响应丢弃、ID 不复用 |
| TEST_VALIDITY | PASS | selection fixture 确定性；真实验收默认 ignored 且缺失浏览器 BLOCKED；无静默 SKIP |
| REAL_BROWSER_VALIDATION | PASS（Chrome/Chromium over CDP） | 12/12 真实 CFT 验收通过；Safari 未在本轮真实验收（NOT_TESTED） |
| REAL_PROVIDER_VALIDATION | PASS（A–F） | 候选 release 二进制完成 A–F 真实任务；无 False Completion；无残留 |
| REGRESSION | PASS | fmt、workspace check、workspace clippy、workspace tests、tools/app 库测试、arch 通过 |
| LOCAL_COMMIT | PASS | `27fca3fb` |
| LOCAL_MAIN_INTEGRATION | PASS（见 integration.md） | 本地 main 快进集成，未 push/tag/release |
| CLEANUP | PASS（见 integration.md） | 专项 worktree/branch 与临时资源清理 |
| R1A_OVERALL_CLOSURE | PASS | 当前可执行范围内满足；Windows/Linux 实机与 Safari 真机分别 DEFERRED/NOT_TESTED |