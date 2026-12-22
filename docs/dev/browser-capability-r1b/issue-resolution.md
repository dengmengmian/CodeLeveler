# R1-B 问题台账（R0 全部问题去向更新）

R1-A 台账已关闭项保持；本表更新 R1-B 相关去向，所有 R0 问题仍有明确状态。R0 证据引用 `docs/dev/browser-capability-r0/issues.md`/`evidence/`。

| ID | R0 证据 | 当前复现 | 根因 | Owner | 修复 | Red | Green | 真实验收 | 最终状态 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| I-01 | is_file 假阳性/非执行/悬空 wrapper 误判可用 | R1-A 已修 | 单事实可用性 | browser/app | R1-A 静态分层；R1-B 开放候选 Invalid/Unsupported + 原因 | R0 fixture 假阳性 | 75 lib + 10 selection | CFT 真机/发现过滤 | 已关闭 |
| I-02 | 失败启动 30s 无 stderr | R1-A 已修 | 不观察 child exit | browser | R1-A try_wait/stderr/exit/Timeout | R0 Run2 30.014s；fast-exit Red | 失败测试 + 真实 E | baseline 30,035ms → 572ms/230ms | 已关闭 |
| I-03 | 默认失败隐藏整个 Browser pack，无 detail/候选 | 有效 | capability 仅 resolve(None) | app + browser | `has_supported_candidate || live`；默认失败返回含候选结构化错误；无候选写入 capability detail；真实默认失败保持工具并显式 chrome 成功 | R0 Run3 无 detail/工具消失 | selection 10 + browser_config 投影测试 | 真实默认失败任务：工具可用、error candidates、显式 POST 成功 | 已关闭 |
| I-04 | 子进程继承宿主 env | 原生/WebDriver 已修 | spawn 未 env_clear | browser | R1-A process allowlist；R1-B 保持；CUA vendor 仅记录 | R1-A 标记泄漏 Red | env 测试/CFT 正常 | 零配置真实 CFT 启动 | 已关闭（原生/WebDriver）；CUA vendor 记录 |
| I-05 | 失败/退出后代残留 | R1-A 已修 | 无组回收/全入口 shutdown | browser/cli | R1-A pgid/Job/reap/Drop+CLI shutdown | 后代存活 Red | 生命周期测试 | 零配置/默认失败/Desktop 后 0 残留 | 已关闭 |
| I-06 | 显式切换破坏共享其他 Session | R1-A 已修 | 直接 shutdown | browser | R1-A Conflict+目标预校验；R1-B 刷新不触碰 live | R1-A Red | 冲突/live refresh 测试 | 真实默认失败不改已有 live（单测/任务） | 本轮关闭最低保护；完整 R3 |
| I-07 | 共用 profile 与文案矛盾 | R1-A 文案已修 | 描述不实 | browser/tools | 描述共享持久 profile、live tabs 不迁移 | R1-A 描述测试 | 描述测试 | 未触碰用户 profile | 本轮关闭文案；Profile 隔离 R3 |
| I-08 | inspect Safe 但硬要求 Internet | R1-A 已修 | risk/scope 不一致 | tools | R1-A risk=Network + 审批测试 | R1-A Red | browser tools 7 测试 | R1-A B/C 任务 | 已关闭 |
| I-09 | 审批证据扩成 unrestricted | R1-A 已修 | 误用 unrestricted_execution | tools/browser | R1-A full_execution + 矩阵 | R1-A Red | 权限矩阵 | R1-A E/默认 | 已关闭 |
| I-10 | metadata 只查字面 host | R1-A 已修规则 | 单次字面检查 | browser | R1-A 规范化/click/redirect/post-check；限制诚实记录 | R1-A Red | metadata 测试 | CFT guard 回归通过 | 本轮关闭导航规则；非网络出口限制 |
| I-11 | discover 读实时 std::env | R1-A 已修 | 混用进程 env | browser | R1-A 全用 EnvSnapshot；R1-B 继续（Windows env 展开也用快照） | R1-A Red | 快照/解析测试 | CFT/OS 真实发现 | 已关闭 |
| I-12 | status 假 Live | R1-A 已修 | 不查 backend liveness | browser | R1-A status 查 is_live | R1-A Red | status 测试 | 强杀真实 CFT | 已关闭 |
| I-13 | pending 取消泄漏 | R1-A 已修 | 无 RAII | browser | R1-A PendingCall/mark_dead | R1-A Red | pending 测试 | 取消真实导航 | 已关闭 |
| I-14 | snapshot 失败也 bump ref | 未改 | generation 语义 | browser | 保留；R1-B 未触达 | — | 既有测试 | CFT b3 回归通过 | R3 |
| I-15 | adopt_new_tabs 并发误归属 | 未改 | 无 opener 归属 | browser | 保留；R1-B 未改 | — | 既有单 Session | CFT 多 Tab 回归通过 | R3 |
| I-16 | 子 Agent 共享 scope | 未改 | writer_scope/browser scope 未分离 | agent/tools | 留 R3 | — | 既有测试 | 未并发验收 | R3 |
| I-17 | 产品/协议硬编码，无 custom/协商 | 部分 | 固定枚举/无协议探测 | browser/app | R1-B 预设数据化 + CFT/Chrome 渠道/非枚举候选发现；未知候选列 Unsupported；自定义/协议协商/开放 candidate id 仍 R2 | — | 预设/未知候选/渠道测试 | CFT 零配置成功；Firefox/ego lite 列 Unsupported | R2（R1-B 发现基础完成） |
| I-18 | 共享浏览器/project profile | 未改 | 产品策略 | app | 保留共享默认；设置披露；per-session R3 | — | — | CFT 隔离 profile 真实运行 | R3 |
| I-19 | Safari 候选/隔离未验证；不查 Safari.app | 部分改善 | 平台限制/静态 | browser/app | R1-B 查 Safari app + safaridriver 静态候选；UI Remote Automation caveat；auto=false | — | 真实发现 Safari candidate/os_default 测试 | 未真实启动 Safari | 未验证（R4）；诚实标注已完成 |
| I-20 | 缺 dialog/upload/download/wait | 未改 | 工具面范围 | browser/tools | 保持 3 工具；未扩 | — | — | — | R2/R3 非目标 |
| I-21 | CUA 独立 Browser Engine 条件可达 | 未改 | 双引擎边界 | 产品/CUA | 保持独立，不合并 | — | — | 未改 vendor | 合理边界/独立专项 |
| I-22 | CUA existing profile 关闭/isolated 限签名 | 保持 | 安全策略 | CUA/产品 | 不改 vendor/不开放 grant | — | — | — | 合理产品限制 |
| I-23 | ego Skill 描述/无外部标记 | 未改 | Skill 路径边界 | 产品/Skills | R1-B 原生发现把 ego lite 列 Unsupported/Skill 边界，不伪装原生；不改 Skill | — | unsupported 测试 | 真实发现 ego lite 列 Unsupported | 独立专项/R3 |
| I-24 | capability 文案硬编码 `~/.leveler`/CodeLeveler 口吻 | 有效（webdriver/工具错误） | 通用层含产品路径 | browser/tools | R1-B 将 Safari/工具错误改为 host-neutral browser settings 文案；候选摘要不再写 available 而写 supported+Remote Automation caveat | — | webdriver/tools 测试 | 真实 error 文案无路径/凭据 | 已关闭（R1-B 文案检查） |
| I-25 | 设置仅 Desktop；effective/重启/无发现列表 | 有效 | 设置/发现投影不足 | app/desktop/cli | R1-B Desktop 真实发现列表/状态原因/重扫/技术路径折叠/保存/重启提示；CLI/TUI 等价设置仍缺 | — | browser_config 投影测试 | 真实 Electron 验收 PASS | 本轮部分处理（Desktop 完成）；CLI/TUI 设置 R2/后续 |
| I-26 | selection 测试 SKIP 假绿 | R1-A 已修 | 空 environment + SKIP | browser tests | R1-A fixture/ignored；R1-B selection 10 确定性 + discovery opt-in + 默认 ignored 不假绿 | R1-A Red | 75 lib / 10 selection | 12 CFT + 1 真发现 | 已关闭 |
| I-27 | CUA page 读用户窗口，权限未验证 | 未改 | CUA 授权边界 | CUA/产品 | 不修 vendor；记录 | — | — | 未触碰 | 未验证/R3 |
| I-28 | ego lite 无外部 CDP 契约 | 保持 | 平台边界 | browser | 不新增 EgoLite enum；R1-B 发现候选为 Unsupported；保持 Skill | — | 真实发现测试 | 真实发现 ego lite Unsupported | 合理产品限制 |
| I-29 | 零配置 OS 自动发现缺失 | 有效 | 仅固定路径+PATH | browser/platform | R1-B macOS LaunchServices/Info.plist 真实发现非标准 CFT；Windows registry/App Paths/注册 fixture；Linux XDG/Flatpak/Snap 解析 fixture；标准目录/PATH 保留 | R0 LS 探针与 PATH 限制 | 平台 parser fixture + 真实 mac 测试 | 真实 mac 发现 dogfood CFT + 零配置 POST 任务 | 已关闭（macOS 实机）；Windows/Linux 实机 DEFERRED/R4 |
| I-30 | OS 注册/wrapper/desktop 信任安全约束 | 设计阶段 | 未实现发现源风险 | browser/platform | R1-B 只读解析、不执行、不 shell；预设/信任分层；未信任不自动；PATH unverified；Flatpak/Snap/batch 拒绝；测试 no-exec/injection/shell/interpreter | — | platform/selection tests | 真实发现 0 进程；零配置无 wrapper | 已关闭（安全基础）；未知协议/强签名 R2/R4 |

## 说明

- I-03/I-29/I-30/I-24 已在 R1-B 关闭；I-25 Desktop 部分完成，CLI/TUI 等价入口未在本阶段范围。
- I-17 从“发现硬编码”推进到数据化预设/开放候选发现；通用协议探测/自定义配置按 R2 未提前实现。
- Windows/Linux 仅解析 fixture + host 条件编译，未冒充真机通过；Safari 真机与签名强校验未验证。