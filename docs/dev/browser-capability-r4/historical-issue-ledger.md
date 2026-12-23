# 统一历史问题台账（R0–R4 对照当前源码与最终候选）

核对方式：读取 R1A/R1B/R2/R3A/R3B0/R3 台账与当前源码/最终候选证据；当前状态按 `CLOSED / REGRESSION / PARTIAL / NOT_REPRODUCED / PLATFORM_DEFERRED / PRODUCT_LIMITATION / OUT_OF_SCOPE` 标记。`R3-R-05` 等原遗留项在本轮按证据关闭或保持限制。

| ID | 历史问题 | 当前状态 | 证据 | Owner | 修复结果 | 平台 | 遗留原因 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| R2-1 | 同名未知 Bundle 被当 Chrome 且可自动选择 | CLOSED | R2 `r2_discovery` 8/8；`platform.rs` 预设/签名校验；R4 `boundaries.json` 发现仅 CFT/Safari/Chromium；未知未自动 | browser discover | 有 bundle_id 未知不放路径回退；签名/Team 校验 | macOS | — |
| R2-2 | 未枚举 Chromium 浏览器永远 Unsupported | CLOSED | `r2_real_browser`（Brave 1/1）、R4 Brave discovery `brave:c66c1b39` 15 caps；无新 enum | browser discover/backend | 开放候选 generic CDP 探测/Backend | macOS | Edge 本机未安装 NOT_TESTED |
| R2-3 | 手动 ego 被 alias 到 Unsupported 自动候选 | CLOSED | `r2_discovery`；R4 `boundaries.json` 显式 ego test 返回明确 Unsupported，无进程变化；手动覆盖仍支持 | browser profiles | 仅去重可用 Candidate；允许显式覆盖 Unsupported | macOS | ego 原生后端不做（见 R4-C） |
| R2-4/6 | Desktop 测试取消后状态 Unverified/闪烁 | CLOSED | R2 Desktop 脚本 + R4 Desktop env rerun passed；attempt 令牌/取消落库 | Desktop | 取消记录失败并防迟到覆盖 | macOS | — |
| R2-5 | ego 探测 scroll 15s 超时/误标 Unsupported | CLOSED | R2 5s timeout/Partial；`verify.rs` 契约；无新增 ego 特殊分支 | browser verify | 单项超时 Unverified，不永久禁用 | all | 冷环境 ego 兼容仅手动实验 |
| R2-7 | 自动发现与手动添加重复/同 exe 冲突 | CLOSED | `browser_r2_manual`/discover 测试通过 | browser discover | 可用重复拒绝给 id；不可用允许覆盖 | macOS | — |
| R2-8 | 配置保存后仍需重启 Runtime | CLOSED | R2 Desktop/R4 Desktop env rerun；`set_configuration` 热应用 | Host/CLI | `set_configuration` 热更新（R4 增同配置短路） | all | — |
| R2-9 | 真实 Brave 首次使用可能重复探测启动 | CLOSED | R4 `real-brave-open-candidate.log` cache hit `via_live_session=true`；Brave provider task 1 launch | browser session/verify | 验证缓存复用（fingerprint 失效策略保持） | macOS | — |
| R2-10 | Windows/Linux 未枚举 Chromium 元数据提示 | CLOSED（代码/确定性） | Linux desktop parser tests 4；Linux cross check 环境受阻；Windows 平台 DEFERRED | browser platform | 解析器共享预设/沙箱判不可启动 | Linux代码/Win DEFERRED | 无真实 Linux/Windows 环境 |
| R2-11 | Partial 仍标整体 Verified/CLI 未列 unverified | CLOSED | R2 `verify`/CLI 测试；R4 无回归；`r4_boundaries` ego test明确 | browser verify/CLI | Partial 区分并显式列出 | all | — |
| R2-12 | Discovery 从 ~16ms 退化到 ~468ms（每次设置/热刷新） | CLOSED（macOS 实测改善） | R3 基线 174.87ms → R4 `browser list` 97.26ms 中位（25 样本，p95 102.82）；剩余 ~76ms OS 签名/输入 | Host/browser session | R4 `set_configuration` 同配置短路、CLI/Desktop 去除重复扫描；保留身份/签名校验 | macOS | 签名校验成本不可跳过（Safari 29.26/Firefox 31.57/ego 11.75ms 等） |
| R3A-I-01 | 成功路径关闭可能丢持久 Cookie（200ms SIGKILL 竞态） | CLOSED | R3 `r3c_persistent_cookie_20_rounds` + `r3b0_graceful...20_rounds`；R4 重跑 r3c 5/5、r3b0 8/8 | browser process/cdp | 优雅等待自然退出+有界降级，先关协议再回收 | macOS | Windows/Linux 真机未测 |
| R3A-I-02 | `window.open` 在 autoAttach 下卡死 | CLOSED | R3B0 popup 20 轮/popup ownership；R4 `r3b0_real_browser` 8/8、Soak 151 popup、P/MA04 | cdp | autoAttach 策略修正+opener 归属 | macOS | 其他 CDP 浏览器版本行为边界待观察 |
| R3A-I-03 | 普通 Chat Session 新进程恢复丢 Browser 激活/虚假完成 | CLOSED | R3-B0 capability resume + P11；R4 T06 跨进程 Resume（run2 首工具 browser_tab 已存在）、RESUME_2/3、TUI resume | session/capability | durable 激活与恢复；不伪造旧 tab | all | 旧 tab 懒启动错误如实返回 |
| R3A-I-04 | `adopt_new_tabs` 跨任务误收养未知 target | CLOSED | R3B0 opener/no-opener popup ownership + `concurrent_clicks...`；R4 soak/MA04 | session | 按 clicked tab opener+before_tabs 过滤 | all | — |
| R3A-I-05 | snapshot 失败仍推进 generation，旧 ref 静默失效 | CLOSED | `r3b0_snapshot_failure_concurrency_and_navigation`；R4 `r3b0` 8/8 | session/refs | 失败不提交 generation/bump 规则 | all | — |
| R3A-I-06 | 父/子共享 BrowserSession/active tab | CLOSED | R3-B Scheme D `browser_scope` child id；R4 MA01/MA02/MA08/T07（2 launches, 独立页面） | tools/session | `session:agent:<id>` 独立 ephemeral 实例 | all | — |
| R3A-I-07 | Server `/v1/capabilities` 开放候选误报不可用 | CLOSED | R4 ISOLATION capabilities browser fact（available/default_available/supported_candidate/candidates）；Server tests workspace | Server/app | 复用共享 `browser_capability_fact` | all | — |
| R3A-I-08 | Server 多 Session 共享浏览器/Profile | CLOSED | R4 SERVER_ISOLATION 两 Session 独立 Cookie/2 launches；MA03 两账号、MA10 同 Session A/B/A | Server/browser | 每 Session 默认独立临时环境；persistent 锁独占 | all | 单租户设计要求（R3-R-04） |
| R3A-I-09 | 跨进程同 Profile 无锁/破坏第一实例 DevToolsActivePort | CLOSED | R4 CLI conflict exit 75；Desktop/CLI conflict；MA06 ProfileBusy；r3d SIGKILL 锁释放 | browser profile | OS `flock`+owner marker，不 KILL/删 owner | macOS | Windows/Linux 锁实现真机未测 |
| R3A-I-10 | 取消/超时/断线未表达 unknown，重试可重复 POST | CLOSED | R4 side-effect before/during×3/kill+explicit retry 全 PASS；MA09 disconnect；`r3d_side_effect` 1/1 | tools/browser | dispatch 前 `not_sent`、后 `unknown`、不自动重放 | all | 迟到的外部副作用仍需人工/显式重试 |
| R3A-I-11 | 同项目 Profile 被多产品共用/跨产品兼容风险 | CLOSED | R3-B/C managed per-environment profile + binding；R4 CFT/Brave 各自 profile/隔离 | browser profile | 环境绑定 browser/candidate；不同产品不共用目录 | macOS | 兼容性observer仅结构/版本 |
| R3A-I-12 | `leveler-browser` 含 CodeLeveler 产品配置路径/文案 | CLOSED | R4 `boundaries.json` 仅 8 处注释命中；Cargo tree 仅 leveler-core | browser | 产品配置/路径归 Host；browser 仅通用契约 | all | — |
| R3A-I-13 | Profile 权限/路径防护不足 | CLOSED | R3 profile-security tests；R4 CLI/Desktop delete/legacy；symlink/owner marker；r4_resources persistent data/cleanup | browser profile | 0700 容器/owner marker/防 symlink | all | Windows ACL 真机未测 |
| R3A-I-14 | Host SIGKILL 后 Chrome 孤儿 | CLOSED（Unix） | R4 `r3d_recovery` 5/5（orphan guard/unrelated sleep 存活）；SHUTDOWN crash PASS；soak 36 crash cycles clean | browser process | Unix orphan guard pipe killpg+disarm | Unix | Windows JobObject 真机 DEFERRED |
| R3A-I-15 | 单一 Live 共享架构 | CLOSED | Scheme D；R4 multi-instance r3b 6/6、资源 1/2/3 实例、MA/T08 | browser session | per-scope ephemeral + per-env instance | all | — |
| R3A-I-16 | 无 Headed/Headless、多 Profile/临时 Profile 管理 | CLOSED | R3 r3c 5/5；R4 CLI 13 步、Desktop env/conflict、Brave headed/headless、TUI env | Host/CLI/Desktop | 命名环境/模式/临时/默认/占用管理 | macOS | TUI 无独立图形管理页（by design） |
| R3A-I-17 | FullAccess 共享浏览器跳过 Tab 所有权/metadata 拒绝 | CLOSED（按契约保留 Full 例外） | R4 `browser` 工具单测 metadata guard Full 绕过/Auto 拒绝；多重启/ownership 仍按 Session；Full 权限测试通过 | tools/execution | Tab/Ref 所有权不因 Full 失效；metadata guard 仍按既有 Full 契约 | all | PRODUCT_LIMITATION：Full 明确放开 Metadata |
| R3A-I-18 | legacy Profile 默认行为/登录态提示 | CLOSED | R3/R4 CLI enable-legacy 原位；Desktop legacy fixture 启用/移除；无自动导入 | Host profile | 仅显式启用；原位不移动/不复制；移除保留数据 | macOS | — |
| R3A-I-19 | Desktop 关窗后 Browser 继续至 daemon idle | CLOSED（行为已定义并验证） | R4 Desktop task：关窗活跃任务触发退出确认；选取消后任务继续完成、重开见结果、mutation=1；正常关闭零残留 | Desktop/Host | 退出前 inspect running + 确认；daemon idle 策略沿用 | macOS | 关窗后窗口消失但 app/daemon 存活至 idle（UX 记录） |
| R3-I-01..11 | R3 已关闭 11 项（隔离/环境管理/锁/unknown/popup/cli/desktop/描述） | CLOSED | R3 台账 + R4 重跑真实回归/业务/多 Agent/Desktop/CLI/TUI | 各 Owner | 见 R3 issue-resolution；R4 未回归 | macOS | — |
| R3-R-01 | 独立第三方兼容浏览器未验证 | CLOSED（macOS Brave） | R4 `brave-discovery-test.json`/`brave-provider-task.json`/`real-brave-open-candidate.log`；官方 DMG 校验/签名；未系统安装 | browser verify | 便携官方 Brave 在隔离 HOME 验证全 15 caps/Provider/Headed/Headless | macOS | Edge 未安装；其他第三方未逐一 |
| R3-R-02 | Safari 真机自动化未测 | NOT_TESTED | R4 `boundaries.json`/`safari-validation.md`；Safari 27.2 candid auto=false；用户既有进程未动 | browser webdriver | 保持 opt-in/明确错误契约；未修改设置 | macOS | 用户会话存在 + 不修改 Remote Automation |
| R3-R-03 | Windows/Linux 真机 + Host SIGKILL | PLATFORM_DEFERRED | Linux DEFERRED（无授权真实环境/交叉编译器缺）；Windows DEFERRED_BY_USER_DECISION；Unix guard PASS | browser process | Unix 完成；Linux代码解析测试通过；Win 清单见 windows-deferred.md | Linux/Win | 环境/用户决定 |
| R3-R-04 | Server 多租户 | PRODUCT_LIMITATION | 文档单租户；R4 Server 隔离/conflict 单 home；无跨租户框架 | Server | 按设计单实例单 home/token | all | 产品范围外 |
| R3-R-05 | 模型把 `environment` 传 `browser_act` 契约摩擦 | **CLOSED（R4）** | `contract-environment-before-after.json`：改前 2/3 trial schema error；改后 3/3 无错误、`env_act=0`、duration 18.6–28.9s；schema 1005→1119 tokens（+11.3%） | tools/browser | 三工具描述澄清仅 browser_tab 接收 environment；不弱化 schema、不加工具 | all | 描述+114 tokens 成本 |
| R3-R-06 | Host 异常退出遗留非 Leveler 锁/未知目录 | PRODUCT_LIMITATION | R3/R4 r3d：仅受控 marked/unlocked ephemeral 清理；不删未知目录；r3d unrelated sleep 存活 | browser profile | 安全保守；不接管未知目录 | all | 设计安全约束 |
| R3-R-07 | 真实外部网站登录/MFA/CAPTCHA | OUT_OF_SCOPE | 所有真实 Provider 任务用本地合成站/合成账号；无真实个人账号/凭据 | test scope | 本地受控登录/Cookie/Expired/IDB 验证 | all | 避免真实账号与凭据；外部认证需单独授权 |
| R4-DISC-01 | 配置未变仍每次重扫发现；CLI/Desktop 重复扫描 | **CLOSED（R4）** | `a2b00cc9` Red→Green 单测；CLI list 20-sample median 174.87→97.26ms；`discovery-performance.md` | browser session/Host/CLI | 同配置短路、单次刷新边界、`view_for_browser_snapshot` | macOS | 剩余 OS 身份/签名成本 ~76ms（不跳过/不永久缓存） |
| R4-HARNESS-01 | Soak 测试脚本关闭新 tab/popup 后未恢复主 tab 导致后台 tab 累积 | CLOSED（测试夹具，非产品缺陷） | 首轮 65min Soak 进程数 430 异常（夹具）；磁盘 ~420MB 为 Chrome cache（clean 375 MiB 同源）；修复后 smoke 122 cycles 进程 25–33；clean 61min Soak 906 cycles/0 错误/进程 14–27 见 soak-test.md | test harness | 关闭 popup/extra 后 `select_tab_in(main_tab)`；headed 清理按进程基线断言 | macOS | 首轮 Soak 仅保留为诊断，不作为产品结论 |
| R4-OBS-01 | T10 FullAccess 中模型用 command+raw CDP 设置文件输入 | **PARTIAL / 风险观察** | `business-acceptance.json` T10；`remaining-risks.md`；服务器返回 UPLOAD UNSUPPORTED、无伪造成功、False Completion 0 | Browser/Execution（架构后续） | 未改产品；记录 FullAccess 本地控制边界与 raw CDP 端口可达 | macOS | 工具面本无 upload；严格单一权威需 devtools pipe/显式能力，超出 R4 |
| R4-OBS-02 | Server SIGTERM 时 active turn 超过 5s grace 强制退出 1 | PRODUCT_LIMITATION（已验证预期） | `evidence/server/drain-active-turn.json`：rc=1, dur=5.12s, warning/reaped；无 panic；正常/crash shutdown 场景 PASS | Server | 文档既有 grace 契约；未改；浏览器进程随后清理（r3d/Server 场景） | macOS | 需足够 grace 或等待 turn 完成；强制退出结果按 unknown/恢复处理 |
