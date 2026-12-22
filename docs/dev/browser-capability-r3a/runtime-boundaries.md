# Runtime 边界与权限 / 外部能力（专项边界）

> 结论先行：原生 Browser 不拥有第二套 Runtime、权限权威、持久化 Session 事实或浏览器进程管理之外的调度系统。边界应保持：**Runtime/Agent** 拥有 Session/Turn/取消/能力激活/外部内容标记/恢复；**Coding ToolHost + Execution** 拥有唯一权限/审批/NetworkScope；**`leveler-browser`** 只拥有浏览器协议、Session/Tabs/Refs/Generation/观测与进程回收；**Product Host** 拥有配置/Profile/设置 UI/生命周期编排；**CUA/ego/MCP** 独立。当前真实越界/遗漏点是父子 Agent 共享 scope、普通 Chat 激活不持久化、Browser capability 仍残留产品配置文案、Server 投影重复；目标设计全部在既有 Owner 上修复，不新增第二套机制。

## 1. 分层职责（现状 vs 目标）

| 层 | 当前实际职责 | 目标约束 | 真实证据 |
| --- | --- | --- | --- |
| Generic Runtime (`runtime/`) | Session/Turn/Task 状态、取消 token、工具准入机制、持久恢复 | 不感知浏览器/Profile；不因 Browser 新增 Agent Loop；恢复不重放副作用 | `runtime/leveler-engine-core/src/...` |
| Agent / Capability Disclosure | `SharedCapabilityActivation::{session,goal}`、`CapabilityDisclosure`、`capability` 控制工具、父子工具继承 | 拥有 Session 激活持久化（Chat 修复）；父子 scope/激活隔离；不把 Profile 策略放进 capability | `domains/coding/leveler-agent/src/capability.rs:140,240,351,389,466` |
| Coding Tools（薄适配） | 3 个工具、scope=session_scope、输入解析/路径候选拒绝、cancellable、输出外部标记由 dispatch 加 | 保持薄；不成为 Profile 管理工具；不持有第二套状态；取消/未知语义在工具结果中诚实投影 | `domains/coding/leveler-tools/src/tools/browser.rs`、`registry.rs:741-747` |
| `leveler-browser` capability | 发现/选择/验证、CDP/WebDriver backend、Live、Tabs/Refs/Gen/观测、进程组、TempProfile、Profile 目录使用 | 拥有 BrowserInstance/ BrowserSession 内部机制；不读产品配置；不新建权限；Profile 元数据/锁/权限由 Host 合同提供；产品无关错误文案 | `capabilities/leveler-browser/src/{session,cdp,webdriver,verify,discover}.rs` |
| Coding ToolHost / Execution | PermissionProfile、NetworkScope、RiskLevel、审批、FullAccess、`full_execution()`、metadata guard 由工具按 full 切换 | 保持唯一权限权威；审批证据不等于 Full（R1 已修）；Full 契约不被 Profile 改变 | `leveler-tools/src/tool.rs:290`、`leveler-execution/src/policy.rs:77`、`tools/browser.rs` |
| Product Host (`leveler-app/cli/server/desktop`) | 组合 Browser 单例、配置、Profile 路径、capability availability、shutdown 编排、Desktop settings/CLI browser commands、Server HTTP 投影 | 拥有 Profile 配置/数据根/锁/UI/生命周期编排；复用现有 App/CLI/Desktop/Server，不新建 Browser 常驻服务；修正 Server 投影共享事实 | `app/src/lib.rs`、`browser_config.rs`、`global_config.rs`、`server/host.rs`、`server/http/mod.rs:531` |
| External CUA / ego / MCP | 独立进程/状态机；默认不注册进原生 Browser；MCP/Skill 工具经 dispatch 外部标记（Skill command 为 Host） | 保持独立；不合并 CUA Browser；不把 CUA existing-profile grant 当 CodeLeveler 权限；不改 vendor；Skill 来源标记仍需独立专项评估 | `capabilities/leveler-cua`、`products/leveler-computer-use`、`dispatch.rs:694-760`、R0 I-21/I-23/I-27 |

## 2. 架构门禁事实

- `.leveler/architecture-boundaries.json` 中 `leveler-browser` 只允许内部依赖 `leveler-core`（`package_allowlists`）；`capabilities/leveler-browser/Cargo.toml` 实际依赖 `leveler-core` + 通用库（tokio/serde/reqwest/tokio-tungstenite/libc/process-wrap）。无产品/CLI/Runtime Host/Coding 域依赖。
- 仍在 `leveler-browser` 内残留产品文案/配置知识：`types.rs:69` `ProductSource::Configured => "configured as [browser].default"`；`webdriver.rs:51-54` `SAFARI_ALREADY_PAIRED` 提到 `set [browser].default in ~/.leveler/config.toml`；`lib.rs`/`session.rs` 注释以 CodeLeveler 口吻。R1-B 曾宣称修正 I-24，但当前源码仍存在 WebDriver 路径（本轮复核发现）。目标：capability 错误只给结构化/中性事实，产品配置提示由 Product/Tool 层补充（R3-C/小重构）。
- `Browser::new(env, profile_dir, configured)` API 与产品无编译依赖；未来 MuxLayer/独立 Host 可复用库，但需要 Profile ID/模式/租约 API 与 Host 中性文案（见 runtime-reuse.md）。
- 三工具保持 `browser_tab`、`browser_act`、`browser_inspect`；`browser_inspect` RiskLevel::Network（R1 修正）；三个工具都要求 `NetworkScope ∈ {Internet, Any}`（`tools/browser.rs`）；`browser_tab` 的 `browser` 参数仅接受内置产品或 Host 候选 ID，拒绝 `/`,`\`,`..`。R2 loaded schema tokens 904（已复核 P05b logs 904）。
- 外部内容标记：`dispatch.rs::source_class` 把 `browser_*`→Browser、`web_fetch/web_search`→Web、`mcp__*`→Mcp；成功结果前置 `[EXTERNAL DATA — source_class=... authority_class=untrusted_data]`；错误结果不加。P01/P03/P04/P05b/E06 真实 Provider 结果均含 marker（counts 见 experiments.md）；Skill 经 `command` 输出仍是 Host 分类（I-23 未改，非本轮范围）。

## 3. Permission Mode 与 FullAccess 边界（结合 Profile 管理）

| 模式 | Browser 工具行为（现状保持） | Profile 管理（目标） |
| --- | --- | --- |
| Full（FullAccess） | `full_execution()` 仅当 profile=FullAccess 且 `network_scope=Internet` 为真；Browser 跳过 metadata 目标拒绝（`session.rs` refuse_metadata 仅 `!unrestricted`）与 Tab 所有权（E09 full 可见其他 Session tab）；审批 0；`--deny-network` 使 network_scope=None→工具 UnsupportedNetworkScope（Full 不撤销运行级限制） | Host 设置/CLI 高级入口仍正常；模型工具不接收任意路径；不新增通用 shell/文件权限拦截；Profile 数据删除是用户操作而非模型权利 |
| Auto（Assisted） | 默认网络允许（R1 文档/现有 policy）；工具按 ownership/metadata guard；风险普通动作默认允许，危险动作审批 | 同上；模型不能新建/删除 Profile；只能使用 Host 暴露的环境候选 |
| Restricted（RequestApproval） | `browser_inspect` 风险 Network（R1 已修），审批后 Internet scope 可通过 gate；`browser_tab/act` 需审批；metadata 与 tab ownership 保持（审批不再解锁 Full，R1 I-09 已修） | 同上；Host 设置入口可管理 Profile，不要求审批工具调用；拒绝动作不得让模型改道或静默产生新 Profile |

- **Authorization Isolation**：Coding ToolHost 是唯一权限来源；Profile 访问授权（哪些 Session/Agent 可使用哪个 Profile）是 Host 资源授权事实，不是模型声明/描述文本；不得由模型“想要 Personal”自然语言直接授权。模型只能看到 Host 已暴露的授权环境候选。
- **Approval Integrity**：保持 R1 已修：审批绑定调用/fingerprint；审批证据不授予 Full；跨 Session/重放拒绝由现有 Runtime 负责；Browser 不缓存审批。
- **外部能力边界**：CUA Driver 使用自身上游权限/授权模型，不把 CodeLeveler Permission Mode 传入 CUA；MCP 工具受 Host 审批/外部标记；ego-browser Skill 通过 command 使用用户真实 profile 的风险保持既有边界（I-23，独立专项/R3 边界提议，不按关键词路由）。

## 4. 本轮审计未改变项（明确）

- 未修改 CUA Driver / `leveler-computer-use` / 任何 vendor 代码；未开启 CUA existing_profile grant；I-21/I-22 边界保持。
- 未修改 ego-browser Skill 或其描述；未实现 Skill 输出外部标记（I-23 仍未闭环，属独立专项）。
- 未修改 Coding ToolHost 权限/审批代码或全量权限测试（依赖 R1/R2 已关闭证据；本轮 P01-P06 使用 full-access 真实运行验证外部标记与工具面）。
- 未新增权限规则、浏览器专属 agent loop、第二套消息队列或 profile 管理模型工具。