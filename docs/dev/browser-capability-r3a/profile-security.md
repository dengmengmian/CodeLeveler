# Profile 安全与数据边界（专项 E）

> 结论先行：本轮不建立独立的 Profile 权限系统或 shell 拦截。Profile 的安全不变量属于 **Host-Authority 资源所有权 + 产品设置入口**：模型永远不能传路径/PID/Profile 目录；Host 固定根目录、稳定 ID、规范化与 symlink 检查、0700/owner marker、独占锁；清理只处理已确认由 Leveler 管理且未占用的资源。通用 FullAccess 下其他工具（shell/文件）仍保持现有产品契约，不因为 Browser Profile 管理新增全局 sandbox。

## 1. 威胁与不变量

| 类别 | 要求 | 当前实现 | 目标实现（R3） |
| --- | --- | --- | --- |
| 路径边界 | Agent 不得通过任意路径选择用户真实浏览器目录 | `Browser` 只接受 Host 传入 `profile_dir: PathBuf`；工具 schema 无 profile/path 字段；`browser` 候选值拒绝 `/`,`\`,`..`（`tools/browser.rs`） | Profile ID 仅由 Host 生成/配置（`^[a-z0-9][a-z0-9_-]{0,63}$`）；路径由固定 root + ID 派生；模型输入只接受 Host 暴露的候选身份，不接受路径/PID/endpoint；Host 设置入口从系统选择器获得浏览器应用路径（R2 已有） |
| 路径规范化 | canonical root、拒绝 `..`/绝对路径拼接/父目录越界 | `Layout::resolve` canonicalize repo；Profile 目录直接 join（无 canonical 校验） | `canonicalize(root)`，join 后 `commonpath == root`；拒绝 symlink 的 Profile 目录/root；创建前拒绝存在但非 Host 管理目录（无 owner marker 且非空） |
| Symbolic link / 路径替换 | 用户/其他进程用 symlink 替换 profile 目录或文件时不跟随到外部 | 无检查；`--user-data-dir` 传给 Chrome 跟随路径 | 创建时 `O_NOFOLLOW`/lstat 检查目录为真实目录且属当前用户；启动前再次校验 id/root/owner marker；拒绝 root 本身是 symlink；删除使用安全递归（拒绝跟随 symlink）；设计 fixture 已校验逃逸拒绝（`evidence/compatibility-fixture.json`） |
| Profile ID 输入 | ID 不能是任意文件系统路径 | 当前无 ID | 固定格式/长度/字符集；不以显示名作路径；显示名仅用于标签；重名 ID 由 Host 生成/检测 |
| 同名/自定义名称 | 同名显示名不冲突/不覆盖数据 | 当前无 | 显示名允许用户修改、可重名（UI 消歧），ID 唯一不可变；改名不移动目录；大小写规范化仅用于显示，不作为路径 |
| 文件系统权限 | Profile 数据仅当前 OS 用户可读 | `LEVELER_HOME` 与 project state 实测 0700；`browser/profile` 由 `create_dir_all` 得 0755（父 0700 保护） | Leveler 创建的 Profile root/data/ephemeral/temp 全部显式 0700（目录）、文件 0600（元数据/owner marker）；启动前检查 root 属主与权限（过宽时警告/修复或 fail closed，Host 策略） |
| 跨项目访问 | 项目 state 不跨项目共享；用户级持久 Profile 授权可控 | 项目 state 按 repo hash；同 Profile 不能跨项目 | 持久 Profile 若为 user-level，需 Host 授权配置（用户显式创建/暴露给任务）；项目级临时/legacy 不越项目；不同项目并发仍靠同一 profile 锁 |
| 跨用户访问 / Server Mode | Server 多 token/多用户不得自动共享登录态 | 当前均共享同一 home/workspace/browser/profile；Server 没有 per-user Profile | 设计 R3-D：先明确 Server 单租户约束（部署文档 + 运行时能力说明）；多用户必须 per-tenant home 或多用户 Profile 授权隔离（不自动共享）；无 Profile 管理端点时不提供跨租户数据接口；服务 `/v1/capabilities` 不泄露 Profile 内部路径 |
| Browser 数据保留 | 不因配置修改/启动失败/单次取消删除持久数据 | 当前无删除路径，只有全项目 clean；启动失败不删目录 | 移除配置 ≠ 删除数据；启动失败/取消不清理持久 Profile；删除数据只在明确用户动作且未占用；临时数据按 BrowserSession/宿主崩溃清理规则 |
| 临时数据清理 | 只清理确认由 Leveler 管理且自己的临时资源 | 验证临时 Profile `TempProfile::create` 0700 + Drop `remove_dir_all`（自身拥有的唯一临时路径） | ephemeral 根下带 owner marker 且无活跃锁的目录才清理；不清理 legacy/持久/未知目录；崩溃遗留锁不自动删除，靠 OS flock 自动释放 + 启动时仅在锁可用时清理 |
| Profile 锁与崩溃恢复 | 两个进程不再无协调写同一目录；崩溃后锁可恢复 | 无 Host 锁；Chrome singleton 停止并发但报底层 exit 21，且代码先删了另一实例 `DevToolsActivePort` | Host 对 `<profile>/profile.lock` 获取 OS 独占 flock（复用 `runtime_boot.rs`/`execution_host.rs` 模式）；锁文件可残留，flock 在进程死亡时自动释放；活锁持有者存在时返回结构化 `ProfileBusy`（含占用者元数据，不删锁/不抢锁/不强杀所有者）；Chrome SingletonLock 保留为浏览器第二道防线，不删除浏览器锁 |
| 日志/错误脱敏 | 错误/日志/诊断不泄露 cookie/token/密码/Profile 内部路径（模型可见） | 工具错误暴露本地路径；`webdriver.rs:51-54` 仍含 `~/.leveler/config.toml`；Tool result 页面内容按 EXTERNAL DATA；错误不含 cookie 内容 | 模型可见错误只含 display name/id/类型化原因/候选摘要；内部路径仅服务端脱敏日志；Profile 内容/路径不进入模型上下文（除非用户显式诊断页，且脱敏）；删除 Profile 默认不展示内部文件内容 |
| 登录态表示 | 不通过文件存在/Profile 目录推断 logged_in | 当前无 logged_in 标志（正确） | 保持；UI 只显示 open/data/busy；需要用户登录时由真实页面行为（重定向/验证码/MFA/登录提示）或用户手动操作产生；不写永久 logged_in、不伪造认证成功 |

## 2. 与 Full / Auto / Restricted 产品契约的关系

- **保持现有唯一权限权威**（Coding ToolHost / `PermissionProfile` / `NetworkScope` / 审批）。Profile 创建/移除/删除数据是产品 Host 设置动作（Desktop/CLI 高级入口），不是模型工具，因此不受模型工具权限影响；用户自己的操作保留其本地用户权限边界。
- **模型侧**：`browser_*` 工具仍要求 Internet/Any scope（`tools/browser.rs` 开头检查），`browser_inspect` RiskLevel::Network（R1 修复）；`with_call_authority(full_execution())` 仍是唯一 Full 开关；审批证据不再解锁 Full（R1 修复，E09/P04 测试通过）。
- **FullAccess**：产品契约要求对已实现能力完全放开、审批 0。Full 下 Browser 会跳过 metadata 目标拒绝与 Tab 所有权（`session.rs:152-155,1539-1555`；E09 实测 `full_sees_other_session_tabs=4`, `full_snapshot_other_tab_ok=true`）。这意味着共享浏览器/共享 Profile 下 Full Session 能看到/操作其他 Session 的 tabs。**这不是新加的权限问题，而是 Full 产品语义**；但多 Agent 隔离期望与共享浏览器存在张力，属用户待决策（见 issues.md，建议 Full 仍保持契约，同时在默认隔离架构下用独立 Profile/实例限制默认共享面）。
- **Profile 资源所有权不变量**：Agent 不能通过任何工具输入选择任意 Profile 目录/候选路径。即使 FullAccess，工具 Schema 本身不暴露 profile 路径参数；Browser 只接受 Host 提供的 `BrowserSession` 配置（候选身份来自 Host/调用参数，路径由 Host 固定）。注意 FullAccess 下通用 shell/文件工具仍可按 OS 权限访问文件，本轮**不**新增针对 Profile 的通用 shell 拦截/额外 sandbox；也不把这一不变量宣称为 OS 安全隔离。
- **Auto / Restricted**：Browser 的常规工具调用成本/审批沿用现有规则；Profile 选择与 Profile 管理不增加新的审批概念或第二套权限系统；Restricted 下 Browser 仍按现有网络 scope/审批工作。
- **外部能力边界**：CUA Driver、ego-browser Skill、MCP 保持独立；原生 Browser 不调用它们授权/Profile；`dispatch.rs` 仅对 `browser_*`/`web_fetch`/`web_search`/`mcp__*` 加外部内容标记，Skill 经 `command` 输出仍为 Host（I-23 现状）；不把 CUA existing-profile 授权读到原生 Browser。

## 3. 清理与删除安全规则（实现验收要点）

1. `remove_profile_config(id)`：只改配置；保留数据；若默认指向它清除 default 并报告；不删除应用/其他 Profile/浏览器进程。
2. `delete_profile_data(id, confirm)`：检查 `id` 合法 + 根固定 + 目录真实非 symlink + owner marker 匹配 + 无活跃锁/无运行实例（锁校验）+ 非 legacy 共享目录；用户明确确认；失败返回结构化原因，不部分删除（可先 rename 到同根隔离名再删除，失败可恢复；或逐项安全删除，不跟随 symlink）。
3. 普通退出/崩溃恢复：绝不删除持久 Profile；仅清理自己拥有且带 marker 的临时目录；不删除浏览器自己的 `SingletonLock` 或 `Cookies` 等内部文件。
4. 配置变更/浏览器升级/降级：不删除旧数据；降级拒绝打开；升级前保留原目录不动；`leveler clean` 对已删项目整 state 的清理保持现有确认语义，不增加自动删 Profile。
5. 日志/错误：失败诊断给出类型化 kind + 脱敏显示名；不打印 cookie 值、token、Profile 绝对路径到模型或对外响应。

## 4. 已验证 / 未验证

已验证：Profile 路径由 Layout 固定；模型工具不接收 profile/path（schema 检查 `allow_unknown_fields` + 候选路径拒绝）；`TempProfile` 0700 清理；profile 目录 0755 + 父 0700 实测；fixture 路径逃逸/显示名隔离/legacy 删除保护设计校验通过；FullAccess Tab 越权（E09）；Restricted/Auto 权限规则来自既有测试与源码（本轮未重跑全量权限矩阵，依赖 R1 已关闭证据）。
未验证：symlink 替换/TOCTOU 实机渗透、跨 OS 用户读取 Profile 数据、Windows ACL、Server Mode 多 token 越权真实试验、Safari 自动化窗口与用户 Safari Profile 的关系（NOT_TESTED）。