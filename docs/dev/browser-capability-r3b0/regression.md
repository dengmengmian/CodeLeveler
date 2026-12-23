# R3-B0 回归保护与既有门禁

## 已执行的确定性/单元测试（本候选）

| 包/测试 | 结果 |
| --- | --- |
| `cargo test -p leveler-browser --lib` | **103 passed, 0 failed**（含新增 shutdown/ProfileBusy/stale-port/opener/snapshot/commit/epoch/capability_fact 测试） |
| `cargo test -p leveler-browser --tests`（非 ignored） | selection、discovery_macos、r2_discovery、r2_selection 等非 ignored 测试全部通过；acceptance/r2_real_browser/r3b0_real_browser 真实浏览器用例为 `#[ignore]` 显式 opt-in |
| 真实 `acceptance -- --ignored`（`LEVELER_BROWSER_ACCEPTANCE=chrome`） | **12 passed**：b1 click、b2 fill/select/submit、b3 navigation/stale、localhost、public internet (example.com)、metadata guard、tabs、screenshot PNG、inspect console/page_errors/network、cancel、kill/disconnect、shutdown process-cleanup（11→0，unrelated 存活） |
| 真实 `r2_real_browser -- --ignored`（开放候选 neutral wrapper → product=None） | **1 passed**：verification via live session cache reuse、open candidate live identity、real page operations（fill/click/fetch/console/page error/network/screenshot/new tab/stale ref/close） |
| 真实 `r3b0_real_browser -- --ignored`（8 tests） | **8 passed**：20 轮 Cookie/LS/IDB（平均 56.4ms、最大 71ms）、window.open 20 轮 max 33ms + target=_blank/async/multi/self-close/iframe/blocked/observability/cancel、popup ownership、snapshot failure/concurrency/navigation/restart、profile conflict sequential+concurrent、already-exited shutdown、open candidate、performance probe |
| `cargo test -p leveler-storage` | **167 passed + 新增 session_capabilities 测试通过**（迁移 0073 升级/旧数据/级联） |
| `cargo test -p leveler-agent --lib capability` | **23 passed**（既有 capability 测试 + 4 新增持久化测试） |
| `cargo test -p leveler-app --test capability_turn_scope` | **6 passed**（含正常重启恢复、从未启用不恢复；被杀进程样本期望按新持久语义更新为恢复激活） |
| `cargo test -p leveler-app --test browser_r2_config --test browser_r2_manual` | 4 + 2 passed |
| `cargo test -p leveler-server --lib --test host_basic` | lib **24 passed**（含新增 browser projection 单测）+ host_basic **4 passed** |
| `cargo test -p leveler-tools --test browser_surface` | 3 passed, **1 pre-existing failure**（见下） |
| `cargo check --workspace --all-features --locked` | PASS（36.6s） |
| `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` | PASS（45.9s） |
| `cargo fmt --all -- --check` | PASS |
| `cargo run -p xtask -- arch` / `./dev arch` | PASS（packages 50 / rules 64 / ratchet 0） |
| 确定性 workspace test gate（config.yaml 范围，排除 execution/tools/agent/app/cli） | 最终候选 `d4dae8e6`：240 result blocks，**6462 passed / 0 failed / 84 ignored**，358.78s（`evidence/workspace-test-gate.txt`） |
| 隔离 Server 真实 HTTP/Provider | P01/P04/P08/P09 + `server-capability-scenarios.json` 全部实际通过；`host_basic`/`lib` 通过 |

## 已知基线失败（与 R3-B0 无关，未修改）

`cargo test -p leveler-tools --test browser_surface` 的 `the_browser_can_be_named_on_the_call_that_starts_one` 在基线 `96e340fe` 即失败：测试断言 `description.contains("Chrome, Edge, Chromium")`，而 `domains/coding/leveler-tools/src/tools/browser.rs` 现有描述为小写 `safari, chrome, edge, chromium`。`git show HEAD:...` 证实两者均在基线如此，本轮未改 `leveler-tools`；按规则不修改无关测试契约，单独记录。

## R1/R2 关键保护核对

- 零配置自动发现/候选身份/签名与身份校验/候选程序变化后验证失效/手动添加/Desktop 测试连接：`r2_selection`、`r2_discovery`、`selection`、`r2_real_browser`、`r2_config/manual` 通过。
- Browser capability 与默认选择解耦；失效默认不替代：`browser` `selection` 与 `capability_fact` 默认失败单独报告（Chrome 显式仍可用）。
- 失效 wrapper 快速返回/最小子进程环境/进程组后代清理/不误杀无关进程：unit `r1a_*` 与 acceptance shutdown/cancel/kill 通过；新增 `ProfileLock` 不改变子进程环境 allowlist。
- 取消及 pending 清理：`PendingCall`/`mark_dead` 保留；shutdown closing gate 拒绝新操作并结算在途等待者；P09 验证。
- Browser liveness/Console/Network/Page errors：acceptance + popup 观测真实测试；断线状态/旧 ref 拒绝 unit+acceptance。
- 三个工具/动作/schema：未改 `tools/browser.rs` 与工具注册；loaded schema 904 tokens 与 R2 一致；Permission Mode：Full/Auto/Restricted 语义未改，测试 `browser_surface`、Full/受限 Tab 测试、P 样本行为一致。
- ToolHost 单一权威/外部网页内容信任标记：未改；P 样本 browser 结果均带 EXTERNAL DATA 标记。
- 外部能力边界：CUA Driver/ego-browser/MCP/MuxLayer 未修改、未用于替代原生 Browser 验收。
