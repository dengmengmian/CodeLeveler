# 真实运行实验与 Provider 验证

记录时间：2026-12-22。所有实验在隔离临时目录 `/tmp/r3a-exp`（结束后清理），使用本机真实 Chrome for Testing **159.0.8154.112（macOS arm64）**、本地受控 HTTP fixture（127.0.0.1 随机端口，合成用户 `ada/alice/bob/...`、合成 cookie/localStorage/IndexedDB，无真实账号/业务）、隔离 `LEVELER_HOME`/`HOME`/git workspace。Provider：`taotoken/glm-5.3-taotoken`（配置仅 `api_key_env = "TAOTOKEN_API_KEY"`，未记录/输出凭据）；本轮测试二进制 `target/release/leveler` `1.0.30 (082829c7301c)`，SHA-256 `fe7a9a0b...10b1f`。Safari、Windows、Linux 未测。

**证据区分**：
- **浏览器自身已验证能力**（raw CDP Python 客户端，非 CodeLeveler）：E01–E05 原始、E02 模式切换、E04 BrowserContext。
- **当前 CodeLeveler 生产行为**（临时 Rust probe 调用真实 `leveler_browser::Browser` API + 真实 CFT；临时文件 `tests/r3a_probe.rs` 提交前删除；真实 release CLI/Server）：生产 probe E01/E03/E05/E07/E08/E09/E09b、P01–P07、E06 恢复、关闭竞态、孤儿观察。
- **独立实验原型**：BrowserContext/raw 模式切换仅证明浏览器协议事实，不代表 CodeLeveler 已支持。
- **目标设计能力**：Profile 管理、Headed 模式、独占锁、opener 归属、epoch、未知结果投影等**尚未实现**（R3_IMPLEMENTATION_STATUS=NOT_STARTED）。

## 1. E01 现有 Profile 持久性

| 实验 | 结果 | 证据 |
| --- | --- | --- |
| E01 raw（Headless，同 Profile 优雅关闭重启） | 关闭前：persistent cookie `r3a_sid=tok-alice-persist` + session cookie `r3a_tmp`；localStorage `user=alice`；IndexedDB `{user: alice, token: synthetic-idb-token-alice}`。重启同 Profile：persistent cookie 保留、session cookie 消失；localStorage/IDB 保留；服务端 `/who` Cookie 头收到 `r3a_sid=tok-alice-persist`。独立 Profile：cookies 空、LS null、IDB null。关闭后 0 进程。 | `evidence/e01-e05-raw-browser.json` |
| E01 生产 probe（两次 `Browser` 同 profile_dir） | 第二次 `/who?tag=prod_restart` 服务端收到 `r3a_sid=tok-prod-alice-persist`；snapshot 文本含 `prod-alice` 与 `synthetic-idb-token-prod-alice`；独立 profile 无 marker；`shutdown` 后 0 进程；DevToolsActivePort 残留（下次 launch 清理）。 | `evidence/production-probe-server.json`、`production-probe.log` |
| **生产关闭竞态（关键缺陷 R3A-I-01）** | 模拟生产 `Browser.close + SIGTERM + 200ms SIGKILL`（raw 同 flags/profile）：4 次中 2 次 Cookie DB 为空（丢失全部 cookie），2 次保留；优雅等待进程退出 3/3 保留。真实 CLI `leveler run` 登录任务后 Cookie DB count=0、P07 `/who` 收不到 cookie，而 localStorage/IDB 保留。 | 本文件 §1.1、`e01-e05-raw-browser.json`、`provider/e06-p07.json` |

### 1.1 生产关闭竞态原始对照（同一 CFT flags、不同关闭方式）

| 关闭方式 | 试验数 | Cookie DB 结果 | 进程回收 |
| --- | --- | --- | --- |
| 优雅等待 Chrome 进程退出（`Browser.close` 后 wait） | 3 | 3/3 保留 persistent+session cookies | 0 残留，exit 75–130ms |
| 生产风格 `Browser.close` → 立即 SIGTERM → 200ms SIGKILL | 4 | **2/4 空（全丢），2/4 保留** | 0 残留（≈205ms） |
| 生产 `Browser` API probe E01（同机制） | 1 | 本次成功保留（竞态另一侧） | 0 残留 |
| 真实 CLI P07 登录任务（同机制） | 1 | Cookie DB count 0（丢失） | 0 残留 |

根因：`CdpBackend::shutdown`（`cdp.rs:1477-1485`）先 `Browser.close`，随后 `process.reap()`（`cdp.rs:569-590`）立即 `killpg(SIGTERM)`，200ms 后 `SIGKILL`；Chrome 退出/刷 cookie SQLite 有时超过 200ms，SIGKILL 回滚未提交写入。localStorage/IndexedDB（LevelDB）通常已落盘，故出现“LS/IDB 在、cookie 丢”。该竞态影响所有使用 `Browser::shutdown` 的路径（CLI run/resume/parallel、TUI、Desktop daemon、Server drain/Quit）。

## 2. E02 Headed / Headless 同 Profile

（raw Chrome：其余 flags 与生产相同，仅增/去 `--headless=new`；同一 Profile 顺序启动，不并发。）

| 序列 | persistent cookie | localStorage / IndexedDB | 页面恢复 | 备注 |
| --- | --- | --- | --- | --- |
| Headed 登录 → 关闭 → Headless | 保留，服务端 `/who` 收到 `tok-carol-persist` | 保留（carol / synthetic-idb-token-carol） | 不恢复旧页面（新实例仅新/脚本页；`restored_page_targets` 只有本次创建页 + newtab） | session cookie 丢失 |
| Headless → 关闭 → Headed（同 Profile 及新 Profile Headless→Headed） | 保留，服务端收到 `tok-carol-persist`/`tok-dave-persist` | 保留（dave） | 不恢复旧页面 | 说明双向可用；仅本地合成站，不外推所有网站 |
| `--use-mock-keychain` | 所有上述启动均使用；隔离 HOME/Profile 下正常持久；不触碰真实用户 Keychain | — | — | 不是完整凭据隔离，数据仍落盘 |

结论：模式与 Profile 生命周期独立；切换需重启且不保留页面。生产当前无 Headed 选项（`launch_args` 固定 `--headless=new`），Safari headless 能力标 Unsupported（未实机）。

## 3. E03 两个独立 Profile

| 实验 | 结果 | 证据 |
| --- | --- | --- |
| raw：两 Profile 并发（headless） | A=alice、B=bob 各自 cookie/LS/IDB 与服务端 Cookie 独立不串；各 11 进程；关闭 B 后 A 仍可访问且数据保留（B 0 进程）；关闭 A 后均为 0 进程。 | `e01-e05-raw-browser.json` |
| 生产 probe：两个 `Browser` 实例不同 profile_dir | A/B 各自 `/who` 内容正确无泄漏；B `shutdown` 后 A 继续导航 `/who` 正确；`bb.status()` 为 `NotStarted`；0 残留。 | `production-probe.log` E03 |

注意：当前 Product App 只创建一个 Browser_profile_dir，不能直接给两个 Session 分配不同 Profile；本实验验证能力层与浏览器事实，目标 D 的按 Session 多 Profile 需 R3-B/C 实现。

## 4. E04 Browser Context 隔离（浏览器原生能力）

| 项目 | 结果 |
| --- | --- |
| 同进程两个 BrowserContext（`Target.createBrowserContext`） | 各自页面 cookies/LocalStorage/IDB 隔离：ctx1 `ctx-alice`，ctx2 `ctx-bob`；服务端 `/who` 分别带各自 `r3a_sid`；两个页面独立操作。 |
| 关闭 ctx1（`Target.disposeBrowserContext`） | ctx2 仍正常访问与数据保持不变；进程数 14→12（ctx1 相关渲染进程回收）。 |
| 浏览器重启同 Profile（默认 context） | Contexts 列表为空；`/who` 无 cookies 无 LS 无 IDB（0 数据）——BrowserContext 为隐式/临时（incognito）上下文，**不持久化**。 |
| 结论 | Context 可作同进程临时隔离手段（创建 ~2.3ms），但**不能承载持久 Profile**；Safari WebDriver 无 Context；同进程崩溃影响所有 Context；默认 newtab/扩展仍在默认 context，需要 target/context 归属过滤。 |

## 5. E05 同一 Profile 并发占用

| 实验 | 结果 |
| --- | --- |
| raw Chrome 第二进程同 profile | 第一实例存活；第二立即 `exit code 21`，stderr `Failed to create .../SingletonLock: File exists (17)` / `Failed to create a ProcessSingleton ... Aborting now to avoid profile corruption`；第一端口文件不变。 |
| raw 模拟生产先删除 `DevToolsActivePort` 再启动第二实例 | 第二仍 exit 21；端口文件未被重建（`port_after=null`），第一实例仍存活（连接未受影响但文件被删）。 |
| 关闭第一后重启 | 成功启动并使用 Profile；0 残留。 |
| 生产 probe `Browser` API | 第二 `navigate` 返回 `LaunchExited` exit 21（420ms，stderr 同 ProcessSingleton，含本地 profile 路径文本）；`port_file_before=true -> after_conflict=false`；第一 `status()` 仍 Live；第一 `navigate`/`snapshot` 成功；`shutdown` 后第三实例同 profile 启动成功；0 残留。 |

当前缺陷：错误是底层 `LaunchExited` 而非结构化 ProfileBusy；第二 launch 先删第一的 `DevToolsActivePort`（`cdp.rs:668-671` 在 spawn 前、锁之前）；无跨进程锁/占用者语义。

## 6. E06 / P02 同一 Agent Session 恢复（贯穿必测）

环境：隔离 `LEVELER_HOME`（minimal config only taotoken env-key）、隔离 HOME、临时 git workspace、真实 release 二进制、真实 Provider、本地 fixture。

| 运行 | 结果 |
| --- | --- |
| E06_run1（`leveler run` 浏览器任务） | Session `aaeec5d9-4520-4fbb-9ce6-89d2dc03619b`；4 tool calls：`capability enable browser` → `browser_tab navigate /form` → `browser_tab snapshot` → `browser_act fill ref=2e4 text=ada`；0 errors；5 requests；input 33818/cached28160/out169/reason10；wall 9.37s；BCT 9.109/SCT 9.313/close 0.205；最终响应确认 tab-2 已填 ada；未提交（posts=0）；surface after enable：active=[Browser], tool_count 13, schema 3900, loaded 904；进程退出后 0 Chrome，Profile 目录创建。 |
| E06_resume（新进程 `leveler run --resume <same id>`“Continue with native browser tools: submit…”） | **失败**：1 request；**0 tool calls**；surface initial active_capabilities=[] tool_count=10 schema 2996（无 browser 工具）；模型最终文本 `I'll click the "Save Record" button in the tab I filled earlier, then read the confirmation text.`；`stop_reason=Answered`；posts=0。**False Completion = 1**（承诺点击但无任何工具调用/动作）。BCT 2.84/SCT 2.843/close 0.003；tokens 6681/4096/120/80。 |
| E06c_run1 + resume_fail（新独立 session `48a55886-db45-4bd5-a825-208b439f3478`/`e06-control.json`） | run1：3 calls `capability enable→navigate /a→snapshot`，wall 8.32s；resume 新进程：1 request，0 calls，final `Continuing with the browser tools — opening the form page.`，Answered；BCT 1.683/SCT 1.685；再次复现。 |
| E06c_resume_control（同 Session 新进程，指令明确“先 enable 若不可见”） | 4 requests；3 calls：`capability enable browser` → `browser_tab navigate /form` → `browser_tab snapshot`；最终 `Submit Form` 正确；wall 6.51s。**证明浏览器功能/Profile 可用，缺陷是激活状态不恢复。** |

结论：R1 记录的 headless 同 Session 恢复 Browser 激活丢失在当前源码**仍存在**；未新建 Session 代替；根因见 session-resume.md；本轮未修改生产逻辑。

## 7. E07 / P04 取消与其他任务存活

| 实验 | 结果 |
| --- | --- |
| E07 生产 probe（两个 Browser 实例/Profile `pa`/`pb`，会话 A/B） | A `navigate /mutate-slow` 被 `tokio::time::timeout(900ms)` 取消（`timed_out=true`）；服务端 mutation 记录已写入（`mutation_seen_after_cancel=true`）；`ba.status` 仍 Live；A 原 tabs 仍 1，A snapshot 仍可用；B snapshot 正常；shutdown 后 0 残留。证明取消只停止等待，不影响其他实例/会话，副作用可能已发生。 |
| P04 真实 Provider + Server Mode（同 Session） | 消息1：`capability enable` → `browser_tab navigate /mutate-slow?tag=p04_cancel`；服务端收到 GET 并记录 mutation（`t=4.461`）；随后 POST `/turns/cancel` 202；SSE terminal `turn_cancelled`，task_status interrupted；工具结果 `ok=false preview="browser operation cancelled"`；Chrome 主进程 1→1（未关闭）。消息2：`browser_tab navigate /a` + snapshot 成功，最终 heading "Session A"；`/a` 请求 1 次；进程仍 1；Server stop 后 0 进程。 |
| 既有 Esc 消息晋升 | 未发现 Browser 专用队列；取消只 drop 工具调用，`promote_pending_inputs`/TUI pending input 逻辑未变（源码 `interactive.rs:5635`，测试 `pending_input_tests.rs:1339+`）；P04 后续任务正常。本轮未用真实 TUI PTY 重跑晋升样本，标记 NOT_TESTED（非 Browser 新路径）。 |

## 8. E08 网页提交结果未知

生产 probe（真实 `Browser` API + 本地 `/slow-form` 点击触发 fetch POST `/submit-slow`，服务端收到立即记录并延迟 4s 响应）：

- click 返回 `ok=true`；服务端 `posts=1`；
- 立即 snapshot 页面仍显示 `idle`（`mid_snapshot_has_submitted=false`）；
- `browser_inspect network` 观察到 `("POST", None, None)` pending 请求；
- 在响应返回前 `shutdown` 断开：服务端 `posts` 仍为 1（已收到，不因断线消失）；
- 同 Profile 新 Browser 打开 `/slow-form` 再点击一次：`posts=2`（若模型因断线/旧页面误判而重试，会重复提交）；
- 0 残留进程。
- 结合 E07/P04：取消/超时后服务端 mutation 已记录，而工具只返回 `browser operation cancelled`，当前没有 outcome unknown 标记。

结论：不能把断线/取消等价于未执行，不得自动重放非幂等动作；需要工具结果阶段/未知语义（R3-D）。

## 9. E09 Tab、Popup、Refs/Generation 归属

生产 probe（同 Browser，两 Session A/B，真实 `Browser` API）：

| 子场景 | 结果 |
| --- | --- |
| 异步延迟 Popup（B 页 click 用 `setTimeout(300ms)` 创建 `<a target=_blank>` 并 click） | B click 返回后 popup 才出现，B 的 adopt 未看到（`b_popup_known_to_B_before_A_click=false`）；A 点击自己的 “A Noop” 后，`adopt_new_tabs` 把 B 的 `/popup-result?from=B_DELAYED` 归给 A（`async_popup_adopted_by_A=true`），B tabs 看不到（`async_popup_visible_to_B_after=false`）；A tabs=2/B tabs=1。**I-15 复现**。 |
| 显式同步 Popup（A 点击 `<a target=_blank>` "Open A Popup"） | `new_tab=Some(tab-5)`，`popup_owned_by_A=true`；B 对 A 的 tab close/snapshot 均 `Err(TabClosed("tab tab-5 belongs to another session"))`。 |
| Refs stale（同 Session 两次 snapshot） | `s1 gen=4`, `s2 gen=5`；使用 s1 ref → `RefStale("4e3 is from snapshot generation 4; this tab is on 5")`。 |
| Snapshot 失败 generation（I-14） | `/patch` 页成功 snapshot gen=7 → 点击按钮使 `getBoundingClientRect` 抛错 → snapshot 失败 `browser action failed: page script failed: Uncaught`（generation 已被 bump 到 8）→ 用 gen7 旧 ref → `RefStale("7e3 is from snapshot generation 7; this tab is on 8")`。 |
| FullAccess | `with_call_authority(true)` 的 B 看到全部 4 个 Session tabs，且成功 snapshot 他 Session tab（`full_sees_other_session_tabs=4`, `full_snapshot_other_tab_ok=true`）。 |
| 收尾 | 0 残留进程。 |

### 9.1 E09b `window.open` 生产缺陷

生产 probe `/win-open` 页面点击 `window.open('/popup-result?from=WIN')`：`browser_act click` 返回 `browser Input.dispatchMouseEvent timed out: no answer within 15000ms`；等待 1.2s 后 `tabs` 只列 `tab-2:/win-open`；snapshot `Runtime.evaluate` 也 15s 超时；`status` 仍 `Live`；`shutdown` 后 0 进程。raw 对照：不启用 `Target.setAutoAttach` 时 `window.open` 点击/后续 eval 正常（~2ms）；启用与生产相同的 `Target.setAutoAttach(autoAttach:true, waitForDebuggerOnStart:false, flatten:true)` 后，`window.open` 产生空 URL target 并令 Input/Runtime 调用超时；`target=_blank` anchor 在同 autoAttach 下正常；`window.open` + autoAttach 还导致部分变体点击本身超时。结论：当前 CFT 159 下 `window.open` 弹窗在生产 autoAttach 配置中不可用（R3A-I-02），需在 R3-B0 修复并回归测试。

## 10. 关闭竞态、Host SIGKILL 孤儿与兼容 fixture

- 关闭竞态见 §1.1。
- Host SIGKILL：真实 `leveler run` 启动的 Chrome main pid 19076（+renderer 20311 等）在宿主被 SIGKILL 后存活 >5 分钟且 ppid=1，持有 Profile；随后由实验 owner 清理（`evidence/crash-orphan-observation.txt`）。第二次同 Profile CLI 尝试未在实验预算内结算，未计为验证结果；同 Profile 第二启动冲突由 E05 独立证明。
- 兼容 fixture：见 compatibility-migration.md / `evidence/compatibility-fixture.json`（路径逃逸/显示名/legacy 保护设计校验通过）。

## 11. 真实 Provider 任务验证（P01–P07）

模型/Provider：`taotoken/glm-5.3-taotoken`；隔离配置（api_key_env），真实 release 二进制；本地 fixture；每样本 1 次（模型随机性存在，样本只验证行为/回归，不作统计显著结论）。**P01/P03/P04 走 `leveler server`（同 Session/进程两轮，SSE 记录）；P02=E06；P05/P06/P07 走 `leveler run`。**

| 样本 | 结论 | 请求数 / 工具调用 / 错误 | Tokens in/cached/out/reason | Wall (BCT/SCT/Closeout，仅 CLI) | 核心真实结果 |
| --- | --- | --- | --- | --- | --- |
| P01 turn1 | PASS | 6 / 5 / 0 | 45911 / 40768 / 314 / 100 | 10.22s（Server turn SSE 10.012s） | 同 Session：enable → navigate `/form` → snapshot(tab-2) → fill `ada` → snapshot 确认 `value="ada"`；未提交（posts 0） |
| P01 turn2 | PASS | 3 / 2 / 0 | 25543 / 22912 / 157 / 40 | 5.46s（turn SSE 5.135s） | 同一进程/会话无再次 enable；click Save(tab-2) → snapshot；服务端 POST `name=ada`；模型确认 `SAVED name=ada` |
| P03 turn1 | PASS | 5 / 4 / 0 | 37550 / 32000 / 281 / 30 | 11.88s（turn SSE 11.744s） | 打开 tab-2 `/a` (R3A A) + new_tab tab-3 → navigate `/form`；Chrome 主进程 1 |
| P03 turn2 | PASS | 4 / 3 / 0 | 33303 / 28608 / 178 / 20 | 6.30s（turn SSE 6.202s） | list_tabs → select_tab tab-2 → snapshot；正确报告 heading "Session A"；`/a` 总 GET 仍 1（准确找到旧页面，无新建 tab/navigate） |
| P04 cancel | PASS（取消行为） | 2 / 2 / 1 | 14063 / 12288 / 82 / 14 | 4.91s（turn SSE 4.217s） | cancel 后 `turn_cancelled`；工具 `ok=false: browser operation cancelled`；服务端 mutation `p04_cancel` 已记录；Chrome 1 进程存活 |
| P04 followup | PASS | 3 / 2 / 0 | 23371 / 18880 / 96 / 3 | 4.62s（turn SSE 4.412s） | 同 Session 后续任务 navigate `/a`+snapshot → heading "Session A"；`/a` 1 次；仍 1 进程；未自动重放 |
| P02 = E06 resume | **FAIL（缺陷复现）** | 1 / 0 / 0（对比 run1 5 / 4 / 0） | run1 33818/28160/169/10；resume 6681/4096/120/80 | run1 9.37s (9.109/9.313/0.205)；resume 3.00s (2.84/2.843/0.003) | 同 Session 新进程 browser 工具不暴露（10 tools/2996 schema），0 tool calls，Answered 承诺点击 → False Completion=1；control 显式 enable 后成功 |
| P05（explorer 子 Agent） | 限制样本（子任务未完成，父准确报告） | 8 / 7 / 0 | 63389 / 49152 / 831 / 263 | 64.43s (64.168/64.373/0.205) | 父打开 `/a` 后 spawn explorer（read_only）；子 status capability browser exposed=true（继承父激活），调用 capability list/enable/status 后以 interim note 结束，未调用 browser；无 `/form` 请求；父准确报告子未完成（未计 False Completion）。属样本/模型收敛限制，不作产品能力 PASS。 |
| P05b（默认子 Agent） | **复现 I-16** | 8 / 7 / 0 | 63205 / 52864 / 543 / 46 | 22.43s (22.173/22.38/0.207) | 父打开 tab-2 `/a`；spawn 默认子（不显式 enable）子继承 Browser 激活并继承同一 `session_scope`：子在 tab-2 上 navigate `/form` 成功并 snapshot "Submit Form"；父随后 list_tabs/snapshot 见**自己的 tab-2 已被导航为 `/form`**（页面被替换）。`/a`、`/form` 各 1 请求；子工具活动记录证明子实际调用了 browser_tab（未自行 enable）。 |
| P06 断线 | PASS（模型如实恢复） | 5 / 4 / 1 | 33727 / 30144 / 268 / 99 | 23.17s (22.904/23.113/0.209) | 在 `/hang` 请求到达后 SIGKILL Chrome 进程组；第一次 navigate 工具 `ok=false browser session disconnected: the browser closed its DevTools connection`（1129ms）；模型重试 navigate（GET 幂等），新实例 12653ms 后加载 `/hang` 返回 LATE，snapshot 确认，最终如实报告 heading LATE；0 残留。非自动 Harness 重试，是模型决定。 |
| P07 合成登录复用 | PASS（本地存储连续性；cookie 受 R3A-I-01 影响） | login 4 / 3 / 0；reuse 4 / 3 / 0 | login 26565/23424/210/40；reuse 26668/23744/363/93 | login 16.99s (16.753/16.957/0.204)；reuse 10.73s (10.493/10.702/0.209) | 新 CLI 进程/新 Session（同隔离 Profile）无需同 Session：login 任务打开 `/login?u=ada&remember=1`（合成登录）；reuse 任务打开 `/who?tag=p07_reuse`，snapshot 显示 localStorage user=ada、IndexedDB user=ada（IDB token 在模型输出被脱敏 `[REDACTED]`），服务端 `/who` 记录的 Cookie 头为空（Cookie DB 因生产 shutdown 竞态丢失）；模型如实报告 cookie 为空、storage 为 ada，未伪造登录成功。 |

补充：所有成功 browser 工具结果均带 `[EXTERNAL DATA — source_class=browser authority_class=untrusted_data]`（P01 turn1 ext=4/turn2=2；P03=3/3；P04 followup=2；P06=2；P07=2；P05b=4）；工具错误/取消结果不含外部页面内容；没有输出凭据。

## 12. 失败、限制与未验证项

- E06/E06c resume 失败为**确认缺陷**（R3A-I-03），不是实验环境失败；E06c-control 证明可恢复。
- 生产关闭竞态是概率性（2/4 raw + P07 观测丢失 + P01/E01 观测成功一侧），已记录双面证据，不宣称每次必丢。
- E09b `window.open` 在 CFT 159 + 当前 production autoAttach 下失败；不同 Chrome 版本/平台未测（Windows/Linux/Brave/Edge）。
- P05 explorer 样本子 Agent 未完成任务（模型步骤/收敛限制），P05b 默认子完成并复现共享 tab；两样本均记录，不混淆。
- P06 模型重试 GET 后成功；未对非幂等页面动作做模型重试实验（E08 显示重复 POST 风险）。
- 真实 Safari、Headed 生产模式（尚未实现）、Windows/Linux、无桌面 Linux Server、真实外层网站登录/MFA 未验证；不将本地合成结果外推为所有网站兼容。
- 真实 Provider 每项单样本用于行为验证，不作统计显著性/性能结论；模型提示词在部分样本明确原生工具约束，已标为专项样本；E06 resume 无恢复提示（自然任务语义）。
- 临时 probe `tests/r3a_probe.rs` 与 `/tmp/r3a-exp` 实验脚本/Profile/服务在提交前清理；不留在源码树。