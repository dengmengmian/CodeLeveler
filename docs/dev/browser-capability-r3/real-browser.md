# 真实浏览器验收矩阵（R01–R46）

环境：macOS 27.2 arm64；Google Chrome for Testing 159.0.8154.112（真实 CFT，`chrome-for-testing:6b400d65`）；合成 127.0.0.1 站点；隔离临时 Profile。未触碰真实用户 Profile/Cookie/密码。独立 Brave/Edge 未安装（见 R45）。最终 release 二进制身份 `1.0.30 (4f190e137aca)` / `a629b4da…`；Rust 真实验收由同一产品提交源码构建。

| ID | 场景 | 结论 | 证据 |
| --- | --- | --- | --- |
| R01 | 零配置默认临时 Browser | PASS | `r3b_default_ephemeral...`；P01 无 `[browser]`/无 wrapper；1 main launch |
| R02 | 同 Session 多轮复用 | PASS | 同测试（同 Session 复用）；P02/P17 Server 两轮 1 launch |
| R03 | 两个独立 Session 并发 | PASS | `r3b_concurrent_first_calls_create_one_instance_per_scope`；R38 两并发 Session 2 实例 |
| R04 | 父 Agent 与子 Agent 并发 | PASS | `r3b_parent_child_and_sibling_scopes_...`；P04 父/子 page A/B |
| R05 | 两个子 Agent 并发 | PASS | P05 两子活动交错 + page-a/page-b 独立保存；`r3b` sibling |
| R06 | 不同 Profile 登录态隔离 | PASS | `r3c_two_persistent_profiles_...` 10 轮；P09/R38 |
| R07 | 同一测试网站不同账号 | PASS | r3c alice/bob 两 Profile 并发 10 轮；P09 A/B/A/B |
| R08 | 同 Profile 并发冲突 | PASS | `r3b_persistent_environment_is_exclusive...`；`r3c_manual_open...`；P10 |
| R09 | 跨独立 CLI Profile 冲突 | PASS | P10：CLI `profiles open --headed` 持锁，另一 CLI Agent 收 ProfileBusy exit/not_sent；r3d cross-process |
| R10 | CLI 与 Desktop Profile 冲突 | PASS | `evidence/desktop/r3-browser-conflict.json`：Desktop 打开持锁 → CLI exit 75 → Desktop 实例存活 → 关闭后 CLI 成功 |
| R11 | 临时 Headless | PASS | `r3c_four_mode_combinations...`（真实 `--headless=new`，清理 data） |
| R12 | 临时 Headed | PASS | 同上（真实 no-headless 启动/窗口，清理 data） |
| R13 | 持久 Headless | PASS | 同上；P06/P07/P18/P19/P20 |
| R14 | 持久 Headed | PASS | 同上；P08 headed 登录；Desktop headed open/close；CLI headed open/close |
| R15 | Headed 登录后 Headless 使用 | PASS | `r3c_persistent_cookie...` 10 轮；P08（main 命令 flag 切换 + acctA/p08marker） |
| R16 | Headless 关闭后 Headed 使用 | PASS | 同上 10 轮反向 |
| R17 | 正常关闭保留持久 Cookie | PASS | r3c 20 轮 + r3b0 20 轮（cookie/ls/idb=true）；P07 `/who` Cookie acctA |
| R18 | LocalStorage / IndexedDB | PASS | r3c `verify_who` 断言 LS/IDB marker；P07/P08 实际页面显示 ls/idb |
| R19 | Session Cookie 正确语义 | PASS | r3c `/session-login` 关闭后 `/who` `SESSION none`；P07 session 为空 |
| R20 | Browser 升级身份失效 | PASS | `r2_discovery::candidate_identity_fingerprint_tracks_program_replacement`；`r2_selection::failed_protocol_launch_...identity_change_invalidates_state`；r3c 版本绑定/降级/升级 observer。无第二真实 CFT 版本可实测（逻辑+绑定已验证） |
| R21 | 浏览器不可用时准确反馈 | PASS | P16 exit 7 启动失败 0 请求、模型如实报告；r3c 无效通道 Unavailable/降级 Conflict |
| R22 | 切换环境不污染原有数据 | PASS | P03 两 Profile alpha/beta；P09；r3d selection 重校验 |
| R23 | 用户关闭浏览器 | PASS | r3c manual KILL → Closed 重开；P14 SIGTERM 后新实例继续 `/page-b` |
| R24 | Browser 崩溃 | PASS | `r3b_crash_is_isolated...`；P13 提交中 SIGKILL → unknown/无重放 |
| R25 | Host 正常退出 | PASS | 所有真实套件/Provider/CLI/Desktop 结束后 0 进程；r3b0 graceful 20 轮 |
| R26 | 受控 Host 异常退出 | PASS（Unix） | `r3d_host_crash_orphan_guard...`（SIGKILL Host → guard 杀浏览器组，unrelated sleep 存活，stale ephemeral 清）；`r3d_cross_process...` SIGKILL 锁释放；Windows 真机 DEFERRED R4 |
| R27 | Agent 任务取消 | PASS | `r3d_side_effect_integrity` 真实测试；P12 Server cancel + followup |
| R28 | Esc 后排队消息继续 | PASS | Server P12 turn_cancelled 后新消息成功；TUI reducer Esc `start_next:true` 晋升测试 + workspace gate；浏览器实例存活 |
| R29 | 同一 Agent Session 恢复 | PASS | P11 `--resume` 新进程无手工 enable；r3b0 capability resume；r3d selection 8 步恢复 |
| R30 | Browser 能力首请求恢复 | PASS | P11 run2 首工具 `browser_tab snapshot`，无 `capability enable`；R3-B0 capability-resume 证据 + `capability_turn_scope` 测试（schema 3900→ current 4001） |
| R31 | Browser stale Ref | PASS | `r3b_crash...` epoch 失效；r3b0 snapshot failure/old ref；`failed_snapshot_keeps_generation...` |
| R32 | 失败 Snapshot 不错误推进状态 | PASS | `r3b0_snapshot_failure_concurrency_and_navigation`；lib `failed_snapshot_commit_keeps_generation_and_old_ref_valid` |
| R33 | window.open | PASS | r3b0 `window_open` 20 轮 max click 39ms；P15 popup signal=p15 |
| R34 | 延迟 Popup 归属 | PASS | `r3b0_popup_ownership_across_sessions`（B 延迟 popup 不归 A、child 归属、opener 关闭后保留、无 opener 不认领）；新单测并发 opener 归属（`ec61cb2c`） |
| R35 | 无 opener 页面处理 | PASS | r3b0 `external_new_page`：A/B 不可见不可操作；Full 可见但不属于 session；scoped snapshot 拒绝 |
| R36 | Server capability | PASS | P17 `/v1/capabilities` 前后 browser 事实；R3-B0 server capability 测试；workspace gate |
| R37 | Server 同 Session 连续性 | PASS | P02/P17 两轮 1 launch；P12 取消后续；P14 关闭后续 |
| R38 | Server 不同 Session 隔离 | PASS | R38 真实 Provider：Cookie acctA/acctB 分离，2 实例，0 残留 |
| R39 | 未知结果不自动重放 | PASS | 副作用真实测试；P12/P13 mutation=1、POST=1 |
| R40 | 持久 Profile 占用与释放 | PASS | P10（已有实例存活/关闭后重开）；r3c manual；r3d cross-process；Desktop conflict |
| R41 | 移除配置保留数据 | PASS | CLI `remove_config_keeps_data`；Desktop 移除配置后 data 保留 |
| R42 | 明确删除测试 Profile | PASS | CLI 未确认 exit 2 保留、确认后删除 data 保留配置；Desktop 二次确认/取消/确认 |
| R43 | 历史 Profile 数据兼容 | PASS | CLI `enable-legacy --project -r3-cli-legacy` 原位启用原文件未变；Desktop legacy 合成 fixture 启用/移除后原数据不变；单测 |
| R44 | Desktop 设置与环境管理 | PASS | `r3-browser-environments.mjs` 全流程 + 4 截图 + 420 desktop tests |
| R45 | 第三方开放候选回归 | **PARTIAL** | 通用开放候选（product=None 中性 wrapper `r2_real_browser` 1/1；manual CFT candidate P18）PASS；独立第三方产品 Brave/Edge 本机未安装 → 真实第三方产品 NOT_TESTED（不冒充） |
| R46 | 真实进程树与资源清理 | PASS | r3b/r3c/r3d/r3b0/副作用测试/GUI/Provider 均 0 残留；orphan guard；r3b0 20 轮 + shutdown；performance 0 leftover |

## 真实浏览器套件结果（最终候选源码）

- `r3b_multi_instance` 6/6（8.30s）
- `r3d_recovery` 5/5（6.70s）
- `r3c_profiles_modes` 5/5（85.91s；含 20+10+10 与 10 轮双账号）
- `r3d_side_effect_integrity` 1/1（1.91s）
- `r2_real_browser` 1/1（3.11s，中性 wrapper 开放候选）
- `r3b0_real_browser` 8/8（45.05s；含 20 轮 Cookie/shutdown/performance/并发 popup）

日志：`evidence/real-browser/r3b-r3d.log`、`r3c.log`、`r3d-side-effect.log`、`r3b0-r2.log`。
