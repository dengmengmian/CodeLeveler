# R1-A 问题台账（R0 全部问题去向）

状态约定：已关闭 / 本轮部分处理 / 当前版本已不存在 / R2 / R3 / R4 / 独立专项 / 合理产品限制 / 未验证 / 明确阻塞。R0 证据列引用 `docs/dev/browser-capability-r0/issues.md` 与 `evidence/`。

| ID | R0 证据 | 当前复现 | 根因 | Owner | 修复 | Red | Green | 真实验收 | 最终状态 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| I-01 | 非执行/悬空 wrapper 误判 available；Run2 30s | 有效 | `is_file()` 单事实 | leveler-browser + app | 静态 Candidate/Invalid/NotInstalled + `validate_executable`；settings `state/launch_verified/note` | PATH fixture 非执行/悬空被接受 | selection 6 + discover 单测通过 | CFT 真实启动/表单通过；失败 wrapper <2s 报原因 | 已关闭 |
| I-02 | launch 等待满 30s 无 stderr/exit | 有效 | `wait_for_devtools` 不观察退出 | leveler-browser | try_wait + bounded stderr + exit status；WebDriver 同步；Timeout 分类 | fast-exit 测试卡 2s watchdog | `r1a_failed_launch...` <2s、退出码/stderr 准确 | baseline E 30,035ms→candidate 572ms；真实 CFT 正常 | 已关闭 |
| I-03 | 默认失败整个 browser pack 不注册 | 有效 | `resolve(None).is_ok()` 单门槛 | app/tools/registry | 留待 R1-B 工具暴露解耦 | 未在本阶段做 Red | — | — | R1-B（待实施） |
| I-04 | CDP/WebDriver/CUA 继承宿主 env；测试标记泄漏 | CDP/WebDriver 有效 | spawn 未 env_clear | leveler-browser | `process.rs` allowlist + `env_clear`；CDP/WebDriver 测试；CUA vendor 只记录 | 测试标记泄漏 | env 单测 + CDP/WebDriver 测试通过 | CFT 在最小环境可启动/导航 | 已关闭（原生/WebDriver）；CUA vendor 内部记录（未改 vendor） |
| I-05 | 失败启动/非 TUI 退出留后代；仅 TUI shutdown | 有效 | 无组回收/无全入口 shutdown | leveler-browser + cli + app | pgid/Job + 幂等 reap + Drop killpg + 失败/取消立即 reap；headless CLIs 显式 shutdown；TUI/Server 复用 finish_shutdown | 失败/取消测试后代存活 | cdp/webdriver/session 生命周期测试通过 | 真实 Provider A–F 每次后 0 残留；取消后 0 残留 | 已关闭（CLI/库真实验证；SIGKILL 限制记录；TUI/Server 路径检查共享） |
| I-06 | 显式切换关闭共享浏览器丢其他 Session tabs | 有效 | session 切产品直接 shutdown | leveler-browser | 新 `Conflict`；其他 Session live tabs 时拒绝并保留；目标先校验再 shutdown | 返回 Unavailable 且旧浏览器被销毁 | 两个 Switch 测试通过 | 真实多 Tab 单 Session 回归通过；多 Session 冲突单测锁住 | 本轮关闭最低保护；完整 R3 |
| I-07 | 所有产品共用 profile 但文案称登录态不保留 | 有效 | 文案与实现不一致 | leveler-browser/tools | 修正 TabInput 描述为共享持久 profile、live tabs 不迁移 | 描述测试旧文案 | 描述测试通过 | 未触碰真实用户 profile；CFT 隔离 profile 验证 | 本轮关闭文案一致性；Profile 隔离 R3 |
| I-08 | inspect Safe 但硬要求 Internet，Restricted 死路 | 有效 | risk 与 network 能力不一致 | leveler-tools | `browser_inspect` risk=Network；Restricted 审批后 Internet scope 可通过 gate；保留 scope 检查 | risk 断言失败 | 风险/批准 inspect 测试通过 | Provider B/C inspect 真实成功 | 已关闭 |
| I-09 | ApprovedOnce/SessionGrant/ApprovedAlways 使 unrestricted | 有效 | Browser 误用 unrestricted_execution | leveler-tools + browser | Browser 改用 `full_execution()`；审批证据不再解锁 tab ownership/metadata | metadata 绕过测试 | Approval/Foreign/Metadata 权限矩阵通过 | Provider E/Full 行为；Restricted 单测 | 已关闭 |
| I-10 | metadata 只查初始字面 host；redirect/click/编码绕过 | 有效 | 单次字面字符串检查 | leveler-browser | authority 规范化（尾点/legacy IPv4/八进制/hex/IPv4-mapped/IPv6 link-local）；click href/form 预检；redirect 网络事件中止；post-URL 检查；CDP best-effort blocked URLs | metadata 变体/click/redirect 失败 | session metadata + acceptance metadata guard 通过 | CFT 字面/click/302 全 Denied，localhost 正常 | 本轮关闭导航目标规则；非网络出口边界限制明确记录（JS fetch 未拦截） |
| I-11 | discover 读实时 std::env | 有效 | 路径构造混用进程 env | leveler-browser | 全部使用 `EnvSnapshot`，无生产 std::env；HOME 测试快照 | 快照测试 | discover 单测通过 | CFT 经冻结 PATH 启动 | 已关闭 |
| I-12 | status 只读内存 disconnected | 有效 | 未查询 backend liveness | leveler-browser | status 调 `backend.is_live()`，dead 返回 Disconnected | dead 仍报 Live | status 测试通过 | 强杀真实 Chrome 后 Disconnected（验收通过） | 已关闭 |
| I-13 | drop CDP call 未移除 pending | 有效 | pending 无 RAII | leveler-browser | PendingCall Drop guard；mark_dead drain；迟到响应忽略；超时/断线测试 | pending 泄漏（代码路径确认） | drop/late/timeout/disconnect 测试通过 | 取消真实导航后 session 可复用（验收通过） | 已关闭 |
| I-14 | snapshot 先 bump，失败也令旧 ref 失效 | 未改 | generation 语义 | leveler-browser | 保留原有语义；验收覆盖 stale/ref 正常路径 | 未在本阶段制造 Red | 既有测试/真实 b3 通过 | CFT b3 通过 | R3（不回归，未宣称修复） |
| I-15 | adopt_new_tabs 未知 target 全归点击 Session | 未改 | 无 opener/并发归属 | leveler-browser | 保留；本轮多 Tab 真实验收通过，不改归属模型 | 未改 | 既有单 Session 验收通过 | CFT D/多 Tab 通过 | R3（并发 Session 隔离） |
| I-16 | 子 Agent 共享父 session scope | 未改 | writer_scope 与 browser scope 未分离 | leveler-agent/tools | 留 R3 | — | 既有测试通过 | 未验收并发子 Agent | R3 |
| I-17 | 产品/协议硬编码，无自定义/protocol 协商 | 未改 | 固定 4 产品枚举 | leveler-browser/app | 留 R2（R1-B 只做零配置已知浏览器/预设） | — | — | — | R2（R1-B 完成自动发现基础，不含未知协议协商） |
| I-18 | 所有 Session 共享一个浏览器/profile | 未改 | 产品策略 | app | 保留共享默认；设置/文档准确披露；per-session 留 R3 | — | 现有 profile 测试 | CFT 隔离 GUI profile | R3（合理共享默认，未宣称隔离） |
| I-19 | Safari availability 只看 safaridriver；隔离未验证 | 部分 | 静态只能证明候选 | leveler-browser/app | Safari 发现用同一 `validate_executable` 静态候选；UI 标注需 Remote Automation/未验证；不放宽 | — | Safari discovery 单测 | 未真实启动 Safari（避免触碰用户设置） | 未验证（Route 4/R4；诚实标注已做） |
| I-20 | 原生缺 dialog/upload/download/wait/JS eval | 未改 | 工具面范围 | leveler-browser/tools | 保留 3 工具；本轮不扩 | — | — | — | R2/R3（明确非目标） |
| I-21 | CUA 有独立 Browser Engine，条件可达第二路径 | 未改 | 双引擎边界 | CUA/Leveler 产品 | 保持独立；不合并；不自动绕过原生失败 | — | 现有边界 | 未做 CUA 实测 | 合理架构边界；独立专项/R3 |
| I-22 | CUA existing profile 关闭；isolated 限 vendor-signed | 保持 | 安全策略 | CUA/产品 | 不改 vendor，不开放 grant | — | — | 未触碰 | 合理产品限制 |
| I-23 | ego Skill 描述压过原生；输出无外部标记 | 自然任务隔离后未复现 | Skill 路径/信任分类 | 产品/Skills | 未改 Skill；本轮自然任务在隔离 HOME 下选择原生工具 | — | — | A 自然任务记录原生路径 | 独立专项/R3（不按关键词路由） |
| I-24 | capability 错误文案硬编码 `~/.leveler` 等 | 未改 | 通用能力文案 | app/agent | 留 R1-B/后续；本轮未把代码冒充通用 | — | — | — | R1-B（discovery capability detail） |
| I-25 | 设置仅 Desktop；effective 可显示不可用；需重启 | 部分 | 设置/发现视图 | app/desktop/cli | R1-A 已增加 state/launch_verified/note 与 candidate badge；发现列表/重扫/测试连接/R1-B | — | 投影单测通过 | node --check；真实 Desktop 留 R1-B | R1-B（完整设置页面）；R1-A 最小真实性投影已做 |
| I-26 | selection 在空 environment 下 SKIP 并 OK | 有效 | 测试依赖全局 environment | leveler-browser tests | 受控 EnvSnapshot/PATH fixture 真实断言；acceptance ignored + BLOCKED；无静默 SKIP | 旧 selection 3/4 SKIP | 6 selection 测试任何主机通过 | CFT acceptance 12/12 | 已关闭 |
| I-27 | CUA page 可读用户窗口；权限未验证 | 未改 | CUA 平台工具/授权 | CUA/产品 | 不修 vendor；文档记录 | — | — | 未触碰用户窗口 | 未验证/R3 |
| I-28 | ego lite 无公开外部 CDP 契约 | 保持 | 边界 | leveler-browser | 不加 BrowserProduct::EgoLite；R1-B 发现可为候选但不得宣称兼容 | — | — | — | 合理产品限制；R1-B 按能力判定 |
| I-29 | 零配置 OS 自动发现缺失 | 有效 | 只有固定路径+PATH | leveler-browser | R1-A 仅静态校验；OS LaunchServices/registry/XDG 留 R1-B | — | — | CFT 通过 PATH wrapper（非 OS 自动发现） | R1-B（待实施） |
| I-30 | OS 注册/URL handler/desktop 安全约束 | 设计阶段 | 尚未实现发现源 | leveler-browser | R1-B 实现只读解析/信任分层/不执行 | — | — | — | R1-B（待实施） |

## 说明

- I-03/I-24/I-25/I-29/I-30 属于 R1-B 零配置发现范围，本轮 R1-A 未冒充关闭。
- I-14/I-15/I-16/I-18 的既有不变量在本次改动中检查/记录，未扩大范围重构。
- 所有 R0 问题均有明确去向，无问题从台账消失。