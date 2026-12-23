# 兼容性与历史数据策略

> 结论先行：**不迁移、不重命名、不删除任何现有浏览器数据**。旧 `<state>/browser/profile` 目录原位保留；新 Profile 配置/数据放在旧版本不解析、不触碰的新命名空间，保证回滚可用；升级后默认行为如何演进是用户产品决策（推荐：新任务默认临时环境 + 对非空旧目录做一次性提示与显式“启用/转换”入口，旧版本回滚仍用旧目录）。

## 1. 历史数据现状与风险

- 旧数据位置：`Layout::browser_profile_dir()` = `<LEVELER_HOME>/state/projects/<encoded-repo>/browser/profile`（`layout.rs:225`）。同一目录被所有产品、所有 Session、所有 `[[browser.custom]]` 共用。
- 本机审计：`find ~/.leveler -maxdepth 6 -name DevToolsActivePort/profile` 未发现任何历史 Profile；不能在无数据时假设其他机器也无数据。
- 历史数据可能包含：Chrome cookies、localStorage、IndexedDB、缓存/服务 worker 等（浏览器内部格式）；不包含明文 Leveler 日志；目录位于 0700 project state 下但 profile 自身模式 0755。
- 旧版本（R2 及以前）行为：一直使用该目录；用户登录过的站点数据仅存在这里；R3 若默认改用临时 Profile 而不提示，用户会认为登录态“消失”。

## 2. 目标存储布局与回滚安全

| 类别 | 位置（R3-C 设计） | 旧版本是否读取/修改 | 说明 |
| --- | --- | --- | --- |
| Legacy 项目 Profile | `<state>/browser/profile`（原位不动） | 是：旧版本继续使用 | 不迁移/不改名/不删除；R3 默认不写；仅显式启用时使用；owner marker 不放在旧目录内以免旧版本/浏览器困惑（或只读识别由 Host 通过固定路径+用户动作；转换时写独立注册映射不移动数据） |
| 新建持久 Profile 配置 | `<LEVELER_HOME>/browser/profiles.toml`（新独立版本化文件，`config_edit` 原子编辑） | 否：旧版本完全不知道此目录/文件，不会因 GlobalConfig `deny_unknown_fields` 失败 | 不修改 `~/.leveler/config.toml` 结构，避免旧版解析新字段失败（`GlobalConfig` 有 `deny_unknown_fields`，`global_config.rs:138,563`）；配置内容含稳定 id/显示名/浏览器绑定/默认模式等 |
| 新建持久 Profile 数据 | `<LEVELER_HOME>/browser/profiles/<profile_id>/`（0700，owner.json） | 否 | 浏览器数据；旧版本使用 legacy 目录，互不干扰；回滚旧版本不会碰新目录 |
| 新 Profile 元数据/锁 | 同数据根下 `owner.json`/`profile.lock`/`profile-meta.json` | 否 | 不含 cookie/密码；降级保护/锁；崩溃后 flock 释放 |
| 临时 Profile | `<state>/browser/ephemeral/<session_token>/`（0700，owner marker） | 旧版本忽略 | Session 结束/启动清理；不保留长期数据 |
| 现有 `[browser].default` / `[[browser.custom]]` | `~/.leveler/config.toml` 原样 | 是 | 继续控制默认浏览器候选/手动浏览器；新 Profile 配置不改这些字段语义；新版本继续兼容解析 |
| 现有会话 DB / settings / 权限文件 | 保持原 schema/语义（若 R3-B0 持久化 Chat capability 激活需新增兼容迁移，遵循现有迁移原则：先备份、旧行可读、版本升级保守拒绝） | 是（旧版迁移兼容按 AGENTS/ARCHITECTURE 持久化规则） | 不在 R3-A 实施；R3-B0 单独设计 |

## 3. 默认行为演进选项（用户决策）

| 方案 | 默认零配置行为 | 优点 | 风险/成本 |
| --- | --- | --- | --- |
| **方案 1（推荐）** | 新 Session 默认使用**每 Session 临时 Profile + 独立 Instance**；旧 legacy 目录保留、不自动使用；首次检测到非空 legacy 目录时一次性提示，Settings 显示“旧版项目数据”可显式“启用为环境”（创建指向旧目录的 legacy Profile 配置，不移动/复制）或保留不动 | 默认多 Agent 隔离/不共享 cookies；旧数据零丢失；旧版回滚继续用 legacy 目录；用户有明确迁移/启用选择 | 升级后原先依赖 legacy 登录态的用户默认任务不会自动登录，需要一次显式启用/重新登录（有提示）；改变当前零配置行为（但零配置任务仍可运行） |
| 方案 2 | 默认继续使用 legacy 持久 Profile（保持行为），仅在用户创建命名 Profile/显式选择临时环境后隔离 | 零行为变化，登录态无缝 | 默认多 Session/多 Agent 继续共享 cookies/Profile；多 Agent 并发同 Profile 冲突/隔离问题持续；不满足 R3 默认隔离目标 |
| 方案 3 | 自动把 legacy 目录转换/移入新命名空间并设为默认 Profile | 用户登录态可能保留 | 违反“不擅自迁移/重命名/复制用户浏览器数据”；跨产品共享目录语义无法安全绑定产品；旧版回滚找不到数据；风险大，不推荐 |

**推荐方案 1**，但默认切换时机/提示方式需用户确认（见最终问题）。无论选择哪种，都遵守：不迁移/不删除/不重命名旧目录；新目录与旧目录隔离；配置 separate 文件保证回滚兼容；不因卸载/配置移除删除数据。

## 4. 合成历史目录 fixture 设计验证

本轮用合成 fixture 验证目标规则（非生产实现；`evidence/compatibility-fixture.json`）：
- 构造 legacy `<state>/browser/profile/Default/Network/Cookies` 合成内容 + marker；新根 `<home>/browser/profiles/<id>/`；显示名 `"../../Personal Business"`（不用于路径）。
- 验证结果：非法 ID（`../outside`、`Personal` 大写、`a/b`、`..`、空、超长）全部拒绝；symlink `escape-link` → `path escape` 拒绝；安全 ID `prof_7f3a2c` 生成目录名正确；新路径使用后 legacy 内容未变且未被使用；删除守卫：新受管目录可删、legacy 共享路径（basename=profile 且父=browser）拒绝、外部目录拒绝。
- 设计可实现性成立；真正的 path canonicalize/flock/owner marker/降级拒绝需 R3-C 生产代码 TDD 实现（含 Windows/Linux 权限/路径差异，未实测）。

## 5. 配置/API/回滚兼容清单

1. `[browser].default` 历史值（产品、候选 ID、custom id）保持解析与行为；R2 `[[browser.custom]]` 保持；不修改 `GlobalConfig` 字段集合（避免旧版本 `deny_unknown_fields` 失败）；Profile 配置独立文件。
2. 工具 schema：保留三工具、旧字段/动作；新增 `environment` 为可选；旧调用省略保持行为（默认环境）；`browser_tab.browser` 语义保留。
3. Server API：现有 `/v1/capabilities` 字段保持并修正 browser 可用事实；不新增 breaking endpoint；Profile 管理仅本地 Host/CLI/Desktop（Server 无远程管理端点避免扩权）。
4. Runtime/Session：不新增浏览器专属状态机；R3-B0 Chat capability 激活持久化若需 schema 变更，按现有迁移流程（备份、版本、旧行兼容、回滚限制说明），并保留进程内快速路径。
5. 回滚：旧版本仍使用 legacy 目录；新版本创建的 Profile 配置/数据旧版本忽略（不删除）；旧版本不会读取 `profiles.toml`/新目录；升级前已存在的 legacy 目录不被新版本写入（除非用户显式启用 legacy 环境）；回滚无需数据还原。
6. 卸载/清理：卸载不移除 `LEVELER_HOME`/Profile 数据；`leveler clean` 现有规则仅已删项目整 state（需确认）；不新增自动删 Profile；删除数据仅用户显式操作（见 profile-security.md）。
7. 跨产品历史目录风险：legacy 目录可能曾被 Chrome/Edge/custom 共用，未验证兼容；R3 新 Profile 绑定单浏览器族/渠道；legacy 启用时要求用户显式选择当前绑定的浏览器族，提示历史目录可能来自其他产品（不自动判定/不复制数据）。

## 6. 验证与未验证

已验证：当前 legacy 路径与配置严格解析源码；本机无既有 Profile；合成 fixture 路径/ID/显示名/删除守卫验证；E01/E02 真实 Profile 数据持久/跨模式。
未验证：真实旧版本二进制读取新 profiles.toml 的回滚（旧版根本不知道文件，预期不受影响；未实跑旧安装版）；legacy 多产品共享损坏实测（禁止）；Windows/Linux 路径/权限/回滚；legacy 目录“非空检测”的真实浏览器数据识别（不能用文件存在推断登录态，仅用于提示存在数据目录的 UI 提示，需用户确认）。