# Headless / Headed 运行模式（专项 F）

> 结论先行：**Profile 生命周期（临时/持久）与浏览器是否显示窗口（Headless/Headed）是两个独立维度**。当前生产实现只有一种组合：CDP 永远 `--headless=new`（`cdp.rs:1563-1577`），Safari 永远启动非 Headless 的自动化窗口（`verify.rs` 将 headless 能力标 Unsupported）。本轮 E02 证明同一持久 Profile 在 Headless/Headed 之间切换数据可用（persistent cookie/localStorage/IndexedDB 全部保留），但页面/tab 不恢复，且必须先关闭当前实例，不能热切换。目标设计允许四种组合（CDP 浏览器），由 Host/Profile/授权会话控制模式，模型只使用 Host 暴露的候选环境；绝不静默降级或在无桌面环境伪造 headed。

## 1. 现有启动参数与真实行为

- CDP `launch_args`：`--remote-debugging-port=0 --user-data-dir=<profile> --headless=new --no-first-run --no-default-browser-check --disable-search-engine-choice-screen --use-mock-keychain`（`cdp.rs:1563-1577`）。没有任何 headed/window 参数或配置入口。
- Safari WebDriver：`safaridriver` 启动自动化窗口，`BrowserCapabilities::for_protocol("webdriver")` 把 `headless`、`console`、`page_errors`、`network` 标 `Unsupported`（`verify.rs:50-112`）。本轮未启动真实 Safari（用户设置/窗口风险；NOT_TESTED）。
- 窗口/进程结束：用户关闭 Headed 窗口（未来实现）等价于浏览器进程退出，CDP WebSocket 关闭→`Live.disconnected`→后续操作 `Disconnected`；下一次 `navigate` 在 `ensure_live` 替换重建（`session.rs:479-612`）。
- E02 原始实测（CFT 159，隔离 Profile，本地合成站点）：
  - Headed 登录（persistent cookie + localStorage + IndexedDB）→ 优雅关闭 → Headless 启动同 Profile：cookie 仍被服务端收到，localStorage/IDB 保留；新实例不恢复原页面（仅新标签页/脚本页）。
  - Headless → Headed 反向同样保留 persistent 状态；session cookie 在任一关闭后丢失。
  - Headless 首次登录 → Headed 后续复用也成立。
  - 全部使用 `--use-mock-keychain`；未触发真实用户 Keychain；不将本地站点结果外推到所有真实网站（SAML/OAuth 设备绑定/指纹/Origin 绑定网站可能要求重新认证）。
- 生产关闭竞态（R3A-I-01）：Headless 生产 `shutdown` 可能丢 Cookie；模式切换若沿用当前 reap 会加重问题。R3-C 实现模式切换必须先修优雅关闭 flush。

## 2. 目标模式模型

| 维度 | 取值 | 权威 | 说明 |
| --- | --- | --- | --- |
| Profile kind | Persistent / Ephemeral | Host 配置/生命周期 | 数据是否长期保留；与是否显示窗口无关 |
| Launch mode | Headless / Headed | Host（Profile 默认模式 + 本次使用由用户/Host 授权的模式） | 启动属性；不可热切换 |
| Browser capability | `headless` fact negotiated per protocol/candidate | `leveler-browser` | Safari `Unsupported`；Linux 无显示环境启动 headed 时返回明确 unsupported/environment error，不自动 headless |

四种组合（CDP 浏览器）：

| Profile 类型 | Headless | Headed |
| --- | --- | --- |
| 临时隔离 | 支持：日常前端调试/自动化；数据随 BrowserSession/清理规则释放 | 支持：需要用户观察/手动验证的临时任务；关闭后按临时生命周期清理 |
| 持久化专用 | 支持：后台自动化复用已登录 Profile | 支持：首次手动登录/重新认证/可见调试；浏览器关闭后 Profile 数据保留，后续可 Headless 使用 |

Safari：Headless **Unsupported**（明确返回）；Headed 自动化窗口仅在 Remote Automation 打开时可用；Leveler 管理专用 Profile 对 Safari **不支持/待验证**（见 profile-lifecycle）。

## 3. 逐项回答（专项 F 12 问）

1. **用户怎样选择显示浏览器窗口？** 产品设置/Profile 设置中选择默认模式（有界面/无界面）；创建持久 Profile 时可选“有界面”用于手动登录；Agent 任务使用该 Profile 默认模式；会话/任务可显式覆盖为 Headed（若宿主显示环境支持且用户授权暴露）。
2. **Agent 能否显式请求显示浏览器？** 可以，但只能选择 Host 在本次会话暴露且授权的环境/模式候选（例如 `personal:headed` 候选 token）；不能传任意路径/启动参数/布尔开关；Host 未暴露 Headed 时返回明确 unsupported/not authorized，不自行显示窗口或静默切回 Headless。
3. **哪些选择属于用户配置？** Profile 是否存在/名称/浏览器绑定/持久或临时/默认模式、允许被哪些会话/Agent 使用、是否允许手动打开窗口/登录；这些存于 Host 配置/设置 UI。
4. **哪些选择属于单次 Session？** 本次启动模式（默认继承 Profile，或由 Host 授权的会话覆盖）、本次使用的 Profile 选择、是否显式打开/关闭；由 Host 分配并租约化，不是 Profile 的永久属性被随意改写。
5. **已经运行的 Headless 能否无损切换 Headed？** 不能。当前协议/进程不支持原地切换；必须关闭 Current BrowserInstance 并以 Headed 重启。不存在“无损切换”承诺。
6. **不能原地切换时怎样准确呈现？** 返回结构化事实：“模式切换需要重启浏览器；当前实例将被关闭（仅当无其他 Session 占用）；Profile 数据保留；Tab/Ref/页面状态不会保留”；若其他 Session 占用该 Profile → `ProfileBusy/Conflict`，不自动关闭；用户/模型需显式确认后重启（UI 操作/ Host 命令，非静默副作用）。
7. **切换模式是否需要重启浏览器？** 是。Headless/Headed 是启动参数（`--headless=new` 有无），进程级。
8. **重启后 Tab 和页面状态哪些可以恢复？** **页面/Tab/Ref/Generation/Console/Network/表单内存态均不恢复**（当前架构不持久化页面；E02 实测新实例不恢复页面）。可通过 Profile 持久化的站点登录 cookie/localStorage/IndexedDB 继续使用（E02；真实站点可能要求重新认证）。任务层可决定重新 navigate 到目标页面，但必须重新 snapshot 获取新 refs，不重放未知副作用。
9. **持久化登录态能否跨 Headed/Headless 使用？** E02 在本地合成站验证 persistent cookie/localStorage/IndexedDB 可以双向复用；session cookie 会丢；真实网站设备/会话绑定可能重新验证；不能保证所有网站。失败时如实报告需要用户重新登录。
10. **浏览器关闭窗口后 Session 如何处理？** 若用户手动关闭 Headed 窗口：BrowserInstance 结束，连接断开，BrowserSession 的 tabs/refs 全失效；状态显示 Disconnected，不放 Running/Live；Agent 正在进行的调用收到 Disconnected（结果可能未知，尤其点击/提交在途）；Session 保留但重新使用需要新实例/重新打开页面。Profile 数据保留（优雅关闭前提下）。
11. **无桌面 Server 环境怎样返回明确结果？** Headed 需要可用图形会话；无 DISPLAY/无桌面/launchd 无 GUI 时启动应返回类型化 `Unsupported`/`LaunchFailed`/环境原因，不静默改为 Headless、不创建假窗口；Server Mode `/v1/capabilities`/Profile 视图按平台报告 headed 可用性；Server 运行时默认 Headless 模式可用（CDP），Safari 不可用（无 macOS GUI/Remote Automation）。本轮未在无桌面 Linux 实机验证（DEFERRED）。
12. **Safari 等不支持 Headless 的产品怎样处理？** `BrowserCapabilities` 已有 `headless: Unsupported` 事实；请求 Headless Safari 时应前置拒绝并说明 Safari 只能使用非 Headless Automation Window，或明确产品能力限制；绝不通过其他产品伪装。真实 Safari 运行本轮 NOT_TESTED。

## 4. 禁止项对照（设计）

- 不把 Headed/Headless 做成可任意热切换的布尔变量：模式是启动租约参数，切换需重建实例并显式告知状态损失。
- 不宣称页面状态能完整保留：只声明 Profile 数据可复用（受站点限制），Tabs/Refs 清空。
- 不自动关闭已有浏览器：切换/重启用前校验 Profile 租约；有其他 Session 占用时拒绝并给出占用信息。
- 无桌面环境不静默执行不同含义的操作：返回 Unsupported/environment error，不降级模式。

## 5. 验收方法（R3-C 将实现）

- 真实 CFT Headed→Headless→Headed 同 Profile（合成 cookie/localStorage/IndexedDB + 服务端 cookie 确认）；断言页面目标不恢复、Refs 全失效、数据保留（使用修复后的优雅 shutdown，重复 N 次含 Cookie）。
- Headed 用户关闭窗口（真实关闭窗口）→状态 Disconnected、不显示 Live；active tool call 的错误为结果可能未知；Profile 数据仍保留。
- 无 DISPLAY（Linux 容器/无 GUI会话或 mock 平台测试）请求 Headed → 类型化错误，不创建进程、不回退 Headless。
- Safari Headless 请求 → `Unsupported`（现有 capability 事实 + 测试）；真实 Safari NOT_TESTED 仍标注。
- 模式重启冲突：Session B 请求重启 Session A 占用的 Profile → `ProfileBusy`，Session A 页面不受影响。
- 负向对照：不重启直接期望 Headless→Headed 生效必须失败/不被支持；不得出现“窗口出现但状态显示 Live 而旧 tab 被冒用”的结果。