# 未来 MuxLayer / 独立宿主复用评估（专项 O）

> 结论先行：`leveler-browser` 目前已经是独立 Rust capability（生产依赖仅 `leveler-core` + 通用库，无 CodeLeveler App/CLI/DB/配置依赖）；协议、发现/验证、Refs/Generation、Tab ownership、进程组回收、最小环境与能力协商都可复用。但当前 `Browser` API 假设“调用方进程内一个 Browser + 一个 `profile_dir` + `BrowserSessionId` 字符串”，没有 Profile 身份/多实例/模式/租约；错误文案残留产品配置路径。MuxLayer Personal Assistant 能复用浏览器发现/协议/Profile 独占进程/ephemeral Profile/Headed 手动登录/CDP headless 自动化，并由自己的 Host/Scheduler/Runtime 驱动；不需要、也不应创建第二个 Runtime、Scheduler 或 Browser 服务。R3 的最小解耦就是把这些事实做成 Host 可传入的显式 Profile/Instance/Session API 并清掉产品文案，不在 `leveler-browser` 塞入 MuxLayer 助手业务。

## 1. 复用能力矩阵（现状可复用 vs 缺口）

| MuxLayer 需求 | 现有可复用 | 缺口（R3 目标补齐） | 归属 |
| --- | --- | --- | --- |
| 浏览器发现（OS 只读） | R2 `discover_all`/`DiscoveryReport`/身份信任/候选 ID/custom | 无产品假设；保留（错误文案中性） | `leveler-browser` |
| 协议握手/能力协商/验证缓存 | R2 `test_candidate`/probe_backend/VerificationStore/能力 facts | 无 | `leveler-browser` |
| 创建专用 Profile / 持久化环境 | 浏览器 `--user-data-dir` 本身能力 | 稳定 Profile ID/配置/数据根/独占锁/降级保护/生命周期 | Host（MuxLayer 自己的配置/存储）提供；capability 提供 Profile 启动接口 |
| Headless 自动化 | CDP backend `--headless=new` | 模式选择参数与能力事实门控；无桌面明确错误 | `leveler-browser` + Host |
| Headed 手动登录 | 浏览器原生窗口可启动（需模式参数；当前 launch_args 硬编码 headless） | Headed 启动参数、窗口关闭检测、模式重启流程/清洗 | `leveler-browser`（启动/进程）+ Host UI |
| 长期个人任务/定时浏览器任务 | Runtime + Scheduler（`leveler-triggers`/产品 schedule） | 浏览器只看作能力，不应内嵌触发器/定时器；由 MuxLayer/Runtime 驱动，Profile 数据持久可复用 | Host/Runtime；Browser 不拥有 Scheduler |
| Session 生命周期/取消/恢复 | Runtime 取消 token、会话/任务持久化、外部内容标记、既有审批/授权接口 | BrowserSession 明确租约与恢复事实；Profile 数据与 Session 生命周期分离 | 通用 Runtime（保留）；MuxLayer 使用自己的 Domain Harness/权限模型 |
| Host Authority 资源与副作用 | 宿主拥有文件/进程/网络权限边界；`Browser` 进程组回收/env 清洗 | Profile 数据根/权限/删除确认由 MuxLayer Host 提供；Browser 不读 `~/.leveler` | MuxLayer Host |
| 模型工具面 | 当前 3 个工具位于 Coding `leveler-tools`（不可直接给 MuxLayer 复用） | MuxLayer 需要自己的薄工具适配（或未来第二消费者稳定后再抽公共薄适配） | MuxLayer Domain；R3 不提前抽象 |

## 2. 当前仍存在的耦合/假设

| 项 | 位置 | 影响 MuxLayer | 最小解耦建议 |
| --- | --- | --- | --- |
| 产品配置文案/错误 | `types.rs:69` `[browser].default`；`webdriver.rs:51-54` `~/.leveler/config.toml` | 独立宿主错误暴露 CodeLeveler 路径/配置名 | 改为结构化/中性 `BrowserError`/detail；产品层提供提示；R3-C 顺手修（I-24 残留） |
| 文档注释口吻 | `lib.rs`、`backend.rs`、`cdp.rs` 多处 "CodeLeveler" | 文档/可维护性 | 改为通用 capability 措辞；不改行为 |
| 单 `profile_dir: PathBuf`、单 Live | `session.rs:69-82` | 不能按 Profile 多实例/模式切换/租约；MuxLayer 若自己维护多 Browser 实例可工作但无协调/锁 | `leveler-browser` 提供 ProfileRoot + ProfileBinding + Instance/Session 显式 API（Host 传根/ID/策略），或保留 `Browser::new` 兼容适配层；不强制 MuxLayer 用 CodeLeveler Layout |
| `BrowserSessionId` 外部字符串 | `session.rs`、tools | MuxLayer 用自己的会话身份字符串即可，但父子/远程身份隔离要由调用方保证 | API 接受 opaque `BrowserSessionId`；Host/Domain 负责从真实 Agent 身份生成不复用 scope；capability 不做 Agent 继承 |
| `BrowserStatus`/discovery 缓存进程内 | `session.rs` | 跨进程恢复要重新发现/验证；MuxLayer 可接受（与 R2 原则一致） | 保留；需明确文档；Profile 数据是唯一持久浏览器事实 |
| `--use-mock-keychain`/隔离 flags 在 capability `launch_args` | `cdp.rs:1563` | 可复用隔离默认，但 MuxLayer 可能需要自己的浏览器启动策略/Profile 参数（如 headed） | 把启动选项结构化为 `LaunchOptions { profile_dir, mode, isolation_env }`，capability 默认安全；Host 不能传任意 shell 参数 |
| 进程回收/孤儿 | `cdp.rs` | MuxLayer 进程崩溃/daemon 生命周期需要自己的守护/守卫；不能依赖 CodeLeveler runtime host | capability 暴露显式 `shutdown`/优雅 flush；Host 负责进程守卫/退出编排（复用通用进程回收原则，不依赖产品） |
| EnvSnapshot 依赖 `leveler-core` | `Cargo.toml` | 可接受（通用 Runtime 基础）；若未来公开 crate 需版本/发布策略 | 遵循 ADR-0001，不在 R3 拆分仓库/发布公共 crate |
| CUA/ego/MCP 外独立 | `capabilities/leveler-cua`、`products/leveler-computer-use`、Skills/MCP | MuxLayer 可选复用 CUA/CLI/MCP，但需自己的授权 UI/权限；不要绑定 CodeLeveler 权限模型 | 保持独立；不在 R3 合并 CUA Browser；MuxLayer 自己定义授权/隐私边界 |

## 3. 能直接复用的场景与边界

- **无头个人自动化（隔离/临时或持久 Profile）**：MuxLayer 依赖 `leveler-browser`（R3 后的 Profile/Instance API），自己提供 Profile 配置/根目录/权限/工具描述；不依赖 CLI/TUI/Desktop/`~/.leveler`/产品 DB。现成调用链：Host 创建 Profile 目录 → `Browser`/Instance navigate/snapshot/act/inspect → 外部内容标记由 MuxLayer 自己 dispatch 加（capability 不拥有标记策略）。
- **长期定时任务示例**（每天上午打开业务后台整理数据）：
  - Scheduler（MuxLayer 或复用 `leveler-triggers` 触发器契约）触发任务；Runtime 创建/恢复 Session/Turn；
  - MuxLayer Domain 指令/工具选择 Profile（Host 已授权持久 Profile，Headed 手动登录已由用户完成）；
  - Host Authority 获取 Profile 独占锁 → 启动 Headless 或 Heeded 实例 → Browser Capability 执行 navigate/snapshot/act → 页面/服务端事实返回；
  - Runtime 结算取消/超时/未知副作用；Profile 数据保留供下次；不把定时/助手业务写入 `leveler-browser`。
- **Headed 手动登录**：MuxLayer UI 以 Headed 模式启动 Profile，用户自行登录，关闭窗口；之后 Headless/Headed 自动任务复用同 Profile 数据（E02 本地验证；真实站点可能要求重新认证/MFA，不保证）。
- **会话取消/恢复**：MuxLayer 定义自己的 Run/Lease 与取消；`leveler-browser` 提供 Instance shutdown/lease release/epoch；不调用 CodeLeveler `Application`/`CapabilityDisclosure`（那是 Coding 产品层）。
- **需要用户真实浏览器/已登录 Chrome**：不在原生 `leveler-browser` 能力范围（C 类非目标）；MuxLayer 可独立复用 `leveler-computer-use` CLI/MCP 或 CUA Driver grant 体系，但必须自己定义用户授权/隐私边界，不得默认复制/连接用户 Profile。

## 4. 结论

- `leveler-browser` 不会反向依赖产品；当前可编译嵌入独立 Rust Host，主要缺口是 Profile/Instance/Session API 与模式/锁/文案，而不是缺少第二套框架。
- 本轮不开发 MuxLayer，不拆仓库、不发布公共 crate、不新增插件 Registry；R3-B/C 的 Profile/Instance 设计须保持产品无关（Host 传入固定根、ID、授权、模式策略），使未来第二消费者可直接复用。
- 最小解耦清单：1) 中性错误/文案；2) 结构化启动选项（headless/headed/profile dir/安全隔离）；3) ProfileRoot/Profile ID/锁由 Host 传/管理；4) 多实例/Session 租约 API；5) 优雅关闭与可选宿主清理钩子；6) 不在 capability 内读 `LEVELER_HOME`/配置/工作区。全部可在现有 crate 内演进，不新增 crate 或服务。