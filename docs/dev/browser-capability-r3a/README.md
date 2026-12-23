# CodeLeveler Browser Capability R3-A — Session, Profile, Continuity & Multi-Agent Architecture

阶段：R3-A（基于包含 R0/R1-A/R1-B/R2 成果的本地 main `082829c7301c`，tree `b045e6df...`，与 R2 最终产品 `e2b6cba1` 的浏览器相关源码一致）
记录时间：2026-12-22（UTC/CST）
本轮性质：**架构审计与设计、真实运行验证**；不修改正式生产行为，**R3 实现未开始**（`R3_IMPLEMENTATION_STATUS = NOT_STARTED`）。

## 核心结论（结论先行）

1. **当前架构**：一个 App/宿主进程只有一个 `Arc<Browser>` 与一个 `Live`（一个真实浏览器进程/后端）；`profile_dir` 固定为项目 state 下 `browser/profile`，所有 Session、Turn、父子 Agent、所有浏览器产品、所有 App 进程共享。Tab ownership 按 `session_scope`（Agent Session ID），父子共享 scope（P05b 真实复现子导航覆盖父页）。浏览器进程/连接/Tab/Refs/观测只存在内存；只有 Profile 目录持久。
2. **已复现高优缺陷**（本轮不修复，列入路线）：
   - **R3A-I-01 持久 Cookie 关闭竞态**：`Browser.close` 后立即 SIGTERM+200ms SIGKILL，抢在 Chrome cookie flush 前；raw 2/4 丢全部 cookie；真实 CLI P07 登录丢 Cookie，localStorage/IDB 保留。
   - **R3A-I-02 `window.open` 弹窗冻结**：生产 `Target.setAutoAttach` 下 CFT 159 `window.open` 导致 Input/Runtime 15s 超时；`target=_blank` anchor 正常。
   - **R3A-I-03 同 Session 恢复激活丢失**：普通 Chat capability 激活只在 App 内存；`leveler run --resume` 新进程首请求仅 10 tools/2996 schema，0 tool calls，模型仍 Answered 承诺（False Completion）；显式 re-enable 后可用（E06/E06c 真实 Provider）。
   - R3A-I-04 `adopt_new_tabs` 跨 Session 误收养延迟 popup（E09）；R3A-I-05 失败 snapshot 也推进 generation（E09）；R3A-I-09 同 Profile 跨进程无锁且先删他实例 `DevToolsActivePort`（E05）；R3A-I-10 取消/断线未表达未知副作用（E07/E08/P04）；R3A-I-07 Server capabilities `resolve(None)` 误报开放候选；R3A-I-08 Server 多 Session 共享 Profile；R3A-I-13 Profile 目录 0755 无显式防护；R3A-I-14 宿主 SIGKILL 留孤儿 Chrome；R3A-I-12 capability 仍残留产品配置文案。
3. **真实浏览器能力**：同 Profile persist cookies（优雅关闭）/localStorage/IndexedDB 跨重启可复用（E01）；Headless↔Headed 同 Profile 数据双向可用但页面不恢复（E02）；独立 Profile 并行隔离、互不关闭（E03）；同进程 BrowserContext 隔离 cookies/LS/IDB 但**非持久**（重启全失，E04）；同 Profile 第二 Chrome exit 21（E05）；真实 Provider P01（同 Session 跨轮填表→提交）、P03（跨轮找回旧 Tab）、P04（取消后新任务继续）、P06（断线后如实恢复）通过；P05b 复现父子共享 Tab；E06 复现恢复失败。
4. **推荐架构（方案 D）**：Profile 管数据身份（Host Authority，稳定 ID/名称独立/绑定浏览器族/渠道/升级降级保护/独占锁/0700/owner marker）；BrowserInstance 管独占真实进程与协议（优雅关闭 flush、模式 Headless/Headed）；BrowserSession 管 Agent 会话使用权与 Tabs/Refs/Generation（父子独立、默认每个 Agent Session 临时 Profile + 独立 Instance）；Tab/Ref/Generation 保留现有机制并修 opener 归属/epoch/失败提交语义。持久 Profile 同时一个 Instance/租约，冲突返回 `ProfileBusy`；不新增 crate/服务/第二套 Runtime/权限/DB 表/消息队列；默认零配置仍可用。
5. **下一阶段**：先做 **R3-B0** 独立小修（激活持久化、优雅关闭 flush、window.open/autoAttach + adopt/generation、Server 投影），再做 R3-B（所有权/多实例/父子隔离/临时 Profile）、R3-C（Profile/模式/UI/CLI/工具环境）、R3-D（恢复/未知副作用/Server 边界）、R3-E（最终统一验证）。
6. **需用户确认**：默认 Profile 策略（推荐新任务默认临时 Profile + legacy 原位保留/提示/显式启用）；legacy 数据不迁移不删除；FullAccess 下共享浏览器跨 Session Tab 是否保持现有完全放开语义；Desktop 窗口关闭后浏览器/daemon 空闲策略；Server Mode 单租户声明/多用户是否后续需要隔离。见 README 末尾“用户决策”。

## 文档索引

| 文件 | 内容 |
| --- | --- |
| [source-identity.md](source-identity.md) / [evidence/source-identity.txt](evidence/source-identity.txt) | 仓库/分支/worktree/HEAD/tree/安装版/测试二进制/R2 ancestry/Cargo 基线；缺失参考文档对照 |
| [current-architecture.md](current-architecture.md) | 专项 A：现状调用链、对象 Ownership 表、15 问、当前架构图 |
| [ownership.md](ownership.md) | 身份关系、Owner 边界、真实所有权缺陷、推荐 Owner |
| [session-lifecycle.md](session-lifecycle.md) | 专项 L：各入口、生命周期矩阵、对象生命周期绑定结论 |
| [profile-lifecycle.md](profile-lifecycle.md) | 专项 C/D：Profile 现有行为 14 问、E01/E02/E04/E05 事实、最小 Profile 模型、绑定/升级/降级/删除 |
| [profile-security.md](profile-security.md) | 专项 E：路径/权限/锁/清理/登录态/日志安全、Full/Auto/Restricted 关系、fixture 校验 |
| [runtime-boundaries.md](runtime-boundaries.md) | Runtime/Capability/Tools/Authority/Product 边界、权限、外部能力（CUA/ego/MCP） |
| [browser-modes.md](browser-modes.md) | 专项 F：Headless/Headed 当前参数、四种组合、12 问、禁止项、验收 |
| [multi-agent-isolation.md](multi-agent-isolation.md) | 专项 G：15 并发场景、方案 A–E 对比、推荐 D 证据、保持/调整/最小交付 |
| [profile-concurrency.md](profile-concurrency.md) | 专项 H：冲突策略 A–E、复用 flock 审计、冲突流程、E05 |
| [tab-ref-generation.md](tab-ref-generation.md) | 专项 I：Tab/Ref/Gen 机制、10 问、I-14/I-15/E09b、目标语义与验收 |
| [session-resume.md](session-resume.md) | 专项 J：九类事实、场景 A–M、E06 根因链、目标设计 |
| [browser-recovery.md](browser-recovery.md) | 断线/崩溃/窗口关闭/孤儿恢复矩阵与流程 |
| [side-effect-integrity.md](side-effect-integrity.md) | 专项 K：副作用五状态、E07/E08/P04、未知结果语义设计 |
| [desktop-ux.md](desktop-ux.md) | 专项 M：信息架构、布局示意、任务状态、状态矩阵、删除确认、CLI/TUI 最小交互 |
| [tool-contract.md](tool-contract.md) | 专项 N：三工具评估、10 问、可选 environment token、schema 成本、测试 |
| [server-mode.md](server-mode.md) | Server Mode 生命周期/权限/共享 Profile/能力投影缺陷/单租户目标 |
| [runtime-reuse.md](runtime-reuse.md) | 专项 O：MuxLayer 复用评估、耦合清单、最小解耦、Scheduler/Assistant 边界 |
| [compatibility-migration.md](compatibility-migration.md) | 专项 二十六：legacy 数据/配置回滚兼容、默认演进方案、fixture 验证 |
| [alternatives.md](alternatives.md) | 方案 A–E 统一评估矩阵、推荐 D 理由、复用/新增/删除、独立交付边界 |
| [target-architecture.md](target-architecture.md) | 12 张 Mermaid 图（当前/目标/Session/Profile/进程/多 Agent/并发冲突/Resume/恢复/登录/临时清理/删除）、身份关系、Owner/落点 |
| [experiments.md](experiments.md) | E01–E09（含 E09b/关闭竞态/孤儿）+ P01–P07 真实 Provider 结果、失败/限制/证据区分 |
| [performance.md](performance.md) | 启动/Tab/Context/双实例/内存/磁盘/进程数测量与 macOS 共享内存口径限制 |
| [issues.md](issues.md) | 问题台账（新 R3A-I-01..19 + R0 I-06..I-27 复核 + 非目标/未验证） |
| [implementation-roadmap.md](implementation-roadmap.md) | R3-B0/B/C/D/E 每阶段目标/非目标/依赖/Owner/契约/TDD/验收/负向/兼容/回滚/完成/集成；下一阶段具体项 |
| [final-gates.md](final-gates.md) | 最终状态门禁表、提交/集成/清理/安装版身份 |
| [evidence/](evidence/) | 脱敏证据：source-identity、runtime-environment、raw E01–E05、生产 probe 日志、server 证据、performance、compatibility fixture、provider/*.json、crash-orphan 观察 |

## 真实实验与验证摘要

- 浏览器：Chrome for Testing 159.0.8154.112（macOS arm64）；Safari/Windows/Linux **NOT_TESTED**，不将 macOS 结果外推。
- 隔离：`/tmp/r3a-exp` 临时目录（结束后清理）、隔离 LEVELER_HOME/HOME/workspace/Profile、本地 127.0.0.1 fixture、合成数据；未触碰用户真实浏览器/Profile/数据库/配置/安装版。
- 测试二进制 `1.0.30 (082829c7301c)` SHA-256 `fe7a9a0b...10b1f`，clean `082829c7` tree 构建；临时 probe 文件将在提交前删除。
- Provider：`taotoken/glm-5.3-taotoken`（单样本行为验证，非统计结论）；P01/P03/P04 Server Mode，P02=E06，P05/P05b 父子样本，P06 断线，P07 合成登录复用。所有成功 browser 结果带 EXTERNAL DATA 标记；True/False Completion 见 experiments/issues。

## 本轮不包含 / 未验证

- 未实现 R3-B0/B/C/D/E；未新增 Profile/Headed/UI/锁/epoch/未知结果代码；未改生产源码；`tests/r3a_probe.rs` 临时探针已删除。
- Safari 真实运行与 Profile、Windows/Linux 实机、无桌面 Server、真实外部网站登录/MFA/验证码、跨产品 Profile 兼容、CUA/ego/MCP 行为未验证。
- 单样本 Provider 不可作统计显著或性能结论；性能为 raw 浏览器基准（含共享内存重复计口径说明），非生产全栈基准。

## 需要用户确认的关键决策（供 R3-C/D 前确认）

1. **默认 Profile 策略**：新会话默认 per-session 临时 Profile（推荐，隔离强；旧项目 Profile 原位保留 + 首次提示 + Settings 显式“启用为环境”） 还是继续默认使用 legacy 项目持久 Profile（保持旧行为、隔离弱）？（见 compatibility-migration.md 方案 1/2/3）
2. **legacy 数据处置**：确认不迁移、不重命名、不删除；是否允许“启用为环境”直接指向旧目录（不复制）；删除数据必须显式二次确认。
3. **FullAccess 与多 Agent 隔离**：保持 Full 完全放开（E09 中 Full 可跨 Session Tab）并在文档明确，还是要求 Full 下也禁止跨 Session 页面访问（会改变产品 Full 契约，需明确批准新的边界）？
4. **Desktop 窗口关闭/daemon 空闲策略**：UI 关闭后浏览器是否保留到 daemon 30min idle（现状），是否希望 live browser 延长空闲/窗口关闭时提示浏览器仍在运行，或按会话空闲关闭？
5. **Server Mode 多租户**：确认 Server 单租户约束（多租户=独立 home/进程）即可，还是 R3-D 要设计 per-user Profile 授权隔离？
6. **Headed/手动登录授权范围**：默认哪些会话/Profile 可请求 Headed；是否需要用户每次 confirm；是否允许模型在授权会话中显式请求 Headed 环境？
7. **模型环境选择**：是否批准在 `browser_tab` 增加可选 Host 暴露 `environment` token（仍三工具，无管理工具）；Profile 管理仅 Desktop/CLI。
8. **R3-B0 启动授权**：是否先批准独立小修（激活恢复、优雅 shutdown、window.open/autoAttach、adopt/generation、Server 投影），不等 Profile 大设计决策。

## 最终 Git / 集成 / 清理状态

见 [final-gates.md](final-gates.md)（文档提交、本地 main 集成为 docs-only、worktree/临时分支/实验进程/临时 Profile 清理、安装版不变）。