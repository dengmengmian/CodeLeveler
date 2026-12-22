# Profile 生命周期与最小 Profile 模型（专项 C / D）

> 结论先行：当前只有 **一个按项目共享的持久 Chrome Profile 目录**，没有 Profile 配置、稳定 ID、命名、临时 Profile、Headless/Headed 选择或 Profile 锁。Profile 内容（Cookies、LocalStorage、IndexedDB）由浏览器拥有且真实可跨进程复用；但生产关闭流程的 SIGKILL 竞态会随机丢失 Cookie（R3A-I-01）。目标设计采用最小分层：Host 持有 Profile 配置/稳定 ID/数据根；浏览器拥有数据内容；`leveler-browser` 管理 Profile 独占的 BrowserInstance 与 BrowserSession 租约；不新增 Cookie/Token 数据库，不推断登录状态。

## 1. 现有 Profile 行为（专项 C 的 14 问）

### 1.1 当前事实

- 目录：`Layout::browser_profile_dir()` = `<LEVELER_HOME>/state/projects/<encoded-canonical-repo>/browser/profile`（`domains/coding/leveler-project/src/layout.rs:225-227`）。
- 创建：首次 CDP launch 在 `CdpBackend::launch_with_metadata_block` 中 `std::fs::create_dir_all(profile_dir)`（`capabilities/leveler-browser/src/cdp.rs:661-668`）；目录模式默认 `0755`（父 project state 目录为 `0700`；实测 `evidence` 中 profile 目录为 `drwxr-xr-x`，project state 为 `drwx------`）。
- 使用：`launch_args` 传 `--user-data-dir=<profile>`、`--headless=new`、`--use-mock-keychain`（`cdp.rs:1563-1577`）。Safari/WebDriver 不传 Profile，只启动 safaridriver 自动化窗口（`webdriver.rs:231`）。
- 清理：没有任何浏览器 Profile 专用清理/登出命令；仅 `leveler clean` 在整项目 state 已失去仓库（`repository_owner` 不存在）时列为 `cleanup` 候选（`leveler-project/src/hygiene.rs:650-683`，非自动化项目需 `NeedsConfirmation`），不是 Profile 级操作。
- Verification 探测 Profile：`leveler browser test`/Desktop 测试连接用 `<home>/cache/browser-verification-profile/verification/...`（`browser_cmd.rs:27`、`desktop_browser.rs:28`、`session.rs:618-719`），每次 `TempProfile` 用 0700 创建并在 Drop 删除；不触碰用户项目 Profile。
- 本机隔离环境实测：没有历史用户项目 Profile 被修改；所有实验 Profile 都在 `/tmp/r3a-exp` 临时根下并在结束后清理。

### 1.2 逐项回答

1. **当前存储在哪里？** 项目 state 根下 `browser/profile`；位于 `LEVELER_HOME`（默认 `~/.leveler`）内，不在 repo 工作区。
2. **谁创建目录？** `CdpBackend::launch_with_metadata_block`（capability 内部）在 CDP 启动前创建；Product Layout 只提供路径。验证临时目录由 `probe_candidate_standalone`/`TempProfile` 创建。
3. **谁拥有目录？** 名义上 Product Layout 决定位置，实际生命周期无人负责：capability 不记录 owner/marker，不清理；Host 只在全项目 state 清理时可能间接处理。没有任何锁。
4. **哪个机制决定目录复用？** 固定路径：同一 canonical repo 的所有 Session、所有产品、所有 App 进程都解析到同一路径；没有配置/模型参数。
5. **浏览器正常关闭后如何处理？** 目录保留；`CdpBackend::shutdown` 发 `Browser.close` 后立刻 `BrowserProcess::reap`（SIGTERM，200ms，SIGKILL）（`cdp.rs:569-590,1477-1485`）。E01 优雅关闭（等待进程退出）后 persistent cookie/localStorage/IndexedDB 全部持久；但生产 reap 实测有 2/4 次 Cookie DB 为空（R3A-I-01），P07 CLI 登录后 Cookie 丢失。
6. **浏览器异常退出后如何处理？** 目录原样留盘；Chrome 自己写 SQLite/LevelDB，异常退出可能留下 journal/WAL，未验证一致性；下次启动同目录继续使用；宿主 SIGKILL 留下孤儿 Chrome 持有 `SingletonLock`（`crash-orphan-observation.txt`），新启动同 Profile 会 exit 21（E05）。
7. **Leveler 重启后是否继续使用？** 是；同一项目同一 `LEVELER_HOME` 的新 App 进程使用同一目录。E01/E07/P07 实测 localStorage/IndexedDB 可复用；Cookie 受 flush 竞态影响。
8. **不同项目是否共享？** 不共享；state_dir 按 canonical repo 路径 hash。不同 `LEVELER_HOME` 也不共享。
9. **不同 Browser 产品是否共享？** 共享同一目录（同一 project 的 Chrome/Edge/Chromium 及 custom candidate 全用同一 `--user-data-dir`）；跨产品兼容性未验证且有风险（R3A-I-11）。
10. **多个进程如何避免同时写入？** 当前没有 Leveler 锁，只依赖 Chrome 自身 ProcessSingleton；第二个进程通常 exit 21（E05 生产 420ms `LaunchExited`；raw 相同）。但 `launch_with_metadata_block` 在 spawn 前会删除 `DevToolsActivePort`，E05 生产实测把第一个存活实例的端口文件删掉（`port_file_before=true -> after_conflict=false`），虽然第一个连接仍可用。
11. **当前是否存在用户实际依赖的历史数据？** 本机 `~/.leveler/state/projects/*/browser/profile` 未发现任何既有 Profile（find 无结果）；不能排除其他机器/其他项目有数据。代码路径说明它是当前唯一持久登录数据位置，必须保留兼容策略（见 compatibility-migration.md）。
12. **如果未来默认改成临时 Profile，会影响已有用户吗？** 会有影响：已有项目 Profile 的 cookies/storage 不再被新默认使用；但旧目录不删除即可避免数据损失；是否提示/迁移需产品决策。设计建议保留旧目录并在 R3-C 首次非空时提示。
13. **`--use-mock-keychain` 对当前 Profile 实际行为？** E01/E02 raw（含假 HOME）显示它让隔离 Profile 正常持久 cookie 并用 mock keychain（不访问用户登录钥匙串）；它不是凭据保险箱：cookie 仍落盘加密（mock keychain 密钥可被同 OS 用户/文件访问利用），不应展示/外泄 Profile 内容。移除该参数会让隔离 HOME 下 Chrome 等待真实 keychain（R1 注释）；保留参数。
14. **敏感数据是否被不必要传递/记录/持久化？** 子进程环境已白名单清理（`process.rs`，R1）；Profile 内容不进入 tool output/日志/DB；但工具结果可能包含页面快照文本（模型可见的页面数据，属预期），持久 Profile 本身含站点 cookies/storage；错误文本不含 cookie。Profile 目录当前无 owner marker 且 0755（父 0700 保护），建议显式 0700 + 固定根 + 所有权标记。

### 1.3 隔离事实（实验，不靠参数名推断）

| 实验 | 真实结果 | 证据 |
| --- | --- | --- |
| E01 raw | 同 Profile 重启后 persistent cookie `r3a_sid`、localStorage、IndexedDB 保留；session cookie 丢失；不同 Profile 完全无数据；服务端 `/who` 收到 cookie | `evidence/e01-e05-raw-browser.json` |
| E01 生产 probe | `Browser` 两次同 profile：第二次 `/who` 服务端收到 `r3a_sid=tok-prod-alice-persist`；localStorage/IDB 保留；独立 Profile 无数据 | `evidence/production-probe-server.json`、`experiments.md` |
| E02 raw | 同一 Profile 依次 Headed→Headless→Headed 与 Headless→Headed：persistent cookie/localStorage/IndexedDB 全部保留；不恢复旧页面（新实例新页面） | `raw-browser.json` |
| E04 raw | 同进程两个 BrowserContext：Cookies/LocalStorage/IndexedDB 分别隔离；释放 ctx1 不影响 ctx2；但进程重启后 Context 数据全部消失（隐式 incognito，非持久） | `raw-browser.json` |
| 生产关闭竞态 | 同 Profile 进程退出时 production-style reap 2/4 次 Cookie DB 为空；优雅等待进程退出 3/3 保留；P07 CLI 登录 Cookie 丢、localStorage/IDB 留 | `experiments.md`、`evidence/provider/e06-p07.json` |
| 同 Profile 并发 | Chrome 第二进程 exit 21 ProcessSingleton；第一实例存活；生产 launch 预删 `DevToolsActivePort` | `production-probe.log` E05、`raw-browser.json` |

## 2. 最小 Profile 模型（目标设计）

### 2.1 概念与权威

```text
BrowserProfile (Host 配置 + 元数据)
  ├─ id: 稳定不可变 ID（例如 prof_<8hex>；不是显示名，不是用户输入路径）
  ├─ display_name: 用户可改显示名（仅 UI 标签，不进入路径）
  ├─ kind: Persistent（用户创建的命名环境）| Ephemeral（Host 为 BrowserSession 自动创建）
  ├─ browser_binding: 绑定的 BrowserFamily/候选身份规则（非固定路径）
  ├─ preferred_mode: Headless | Headed（默认启动模式，可被显式单次选择覆盖）
  ├─ data_dir: Host 派生（固定根 + 校验后的 id；不写入配置供模型使用）
  └─ status（运行时投影）：Idle / Open(owner session)/Busy/Unavailable (不持久为 logged_in)
```

- **Profile ID 必须稳定且与显示名分离**；显示名可改不影响数据目录；模型可见的候选标识只能来自 Host 暴露，不接受任意路径。
- **Profile 数据由浏览器拥有**：cookies/localStorage/IndexedDB/站点存储留在浏览器自己的目录；Leveler 不建 Cookie 数据库、不复制/同步 Token、不提取密码、不写 `logged_in`。UI/模型只能陈述“页面当前表现 / 是否被要求重新登录 / 浏览器是否打开”；不能由文件存在推断登录态。
- **Profile 配置存放**：复用现有全局配置 `~/.leveler/config.toml`（或项目覆盖）新增 `[[browser.profiles]]` 类声明（具体字段名在 R3-C 设计时固定，含稳定 id、name、browser binding、preferred mode 等）；不新增 SQLite 表，不新增第二套配置系统。Profile 元数据文件（owner.json / profile-meta.json：id、kind、binding、last_used_browser_version、owner marker）放在 Host 管理的数据根内，原子写、不含 cookie/密码。
- **数据目录**：
  - 持久：`<LEVELER_HOME>/browser/profiles/<profile_id>/`（用户级可跨项目复用个人环境；如果产品最终选择项目级作用域，则放 `<state_dir>/browser/profiles/<id>/`，由 Host 固定二选一，不双写）。Leveler 创建的目录必须 0700，拒绝 symlink/父路径逃逸，固定 owner marker。
  - 临时：`<state_dir>/browser/ephemeral/<browser_session_or_slug>/`（或宿主指定的临时根），仅 Host 创建，0700 + owner marker；Drop/会话结束清理；主机崩溃后下次启动只清理带合法 owner marker 且不在活跃锁中的临时目录。
  - 兼容旧目录：`<state_dir>/browser/profile` 保留原位置不动，作为 legacy 项目 Profile（见 compatibility-migration.md）。不重命名/不迁移/不自动删除。

### 2.2 Browser 绑定规则（回答 Q3–Q8）

| 问题 | 目标决定 | 理由/证据 |
| --- | --- | --- |
| 是否绑定浏览器产品？ | **绑定稳定 BrowserFamily/产品身份（如 Chrome/Edge/Brave/Safari 支持的浏览器族）+ 渠道约束**；不绑定固定绝对路径 | Profile 数据格式与密钥按浏览器产品/渠道相关；升级/路径变化不应使登录数据立即失效；多个 Chromium 产品共用目录未验证（I-07） |
| 是否绑定具体 Candidate？ | 不硬绑定具体 candidate id/path；每次启动用当前发现中属于该产品/可信身份的 candidate | 允许升级或同产品路径变化继续复用；R2 的候选身份/验证缓存失效机制保留 |
| 浏览器升级后如何复用？ | 自动允许同产品同渠道升级；启动前按身份指纹重新验证协议，成功后更新 `last_browser_version` | 升级是正常路径；Chrome 向上兼容自身 Profile |
| 降级如何避免损坏？ | 记录 `last_browser_version`；若当前版本 < last_version，默认**拒绝打开**并返回明确 downgrade 错误（不静默尝试/不自动清数据）；用户需显式确认或另建 Profile | 浏览器 Profile schema 不保证向后兼容；Chrome 自身对 dowgrade 也警告/拒绝 |
| 同产品不同渠道能否共享？ | 默认不允许（stable/beta/dev/canary 各自绑定）；**仅同产品同渠道**共享同一 Profile | 渠道可能不同版本/实验 schema；保守简单 |
| 不同浏览器产品能否共享目录？ | **禁止**；每个 Profile 目录只允许绑定产品启动。切换产品必须换 Profile；legacy 共享目录例外只按旧默认保留，标记为兼容只读风险说明，不扩展新用途 | Chrome/Edge/Brave 虽同 CDP，但 Profile 数据/密钥不保证互通；R2 无跨产品验证 |
| 临时/持久是否同一创建机制？ | 共用 Host 目录安全/权限/锁/owner marker 机制与 `leveler-browser` 启动接口；Profile 生命周期策略不同（临时自动清理 vs 持久保留）；临时 Profile 不绑定固定浏览器产品，首次创建时按本次选中的候选族记录绑定 | 避免两套创建/路径逻辑；临时仍要防止跨族/锁冲突 |
| 恢复/验证缓存 | Profile 可复用只证明数据目录存在；协议验证仍按候选身份重新做；登录态不可持久化为标志 | R2 验证缓存进程内、按指纹失效；产品原则不得伪造登录状态 |

### 2.3 Profile 创建/打开/关闭/删除流程

- **创建（UI/CLI，高级能力）**：用户选择名称、浏览器（R2 candidate/product 列表）、临时/持久（临时通常由系统自动，不要求用户先建）、默认模式（有界面/无界面）；Host 生成稳定 `prof_<hex>`（不接受用户输入作为路径）、校验/创建 0700 目录 + owner marker、写配置；若浏览器升级/无候选则显示 candidate 状态而非伪可用；不启动浏览器直到“打开”或首次任务使用。
- **手动登录（Persistent + Headed）**：用户点击“打开专用浏览器”→ Host 独占获取 Profile 锁→ 启动 Headed 浏览器（`--user-data-dir=<profile>/data`，无 `--headless=new`；保留 `--use-mock-keychain` 等隔离 flags）→ 用户自行完成网站登录/验证码/MFA → 用户关闭浏览器窗口 → Host 检测进程退出 → **优雅 flush**（等待进程退出/超时后才强杀）→ 释放锁；数据保留。下次 Agent 任务以 Headless 或 Headed 使用同 Profile（E02 证明持久数据跨模式可用；不恢复旧 tab/页面）。
- **Agent 使用**：Host 为 BrowserSession 分配 Profile（默认 ephemeral；持久 Profile 仅当 Host/用户授权明确暴露给该任务/会话），集齐启动选项（模式以 Profile/宿主设置与单次显式覆盖为准，调用参数不传路径）→ 获取 Profile 独占锁 → 启动或附挂专属实例 → 执行任务 → Session 结束释放租约。第二个使用者在占用期间得到明确 `ProfileBusy/Conflict`（含占用者/建议，不无限等待、不自动重启 Agent、不复制 Profile、不删锁）。
- **模式切换（Headless↔Headed）**：不是热切换；必须关闭该 Profile 的当前 BrowserInstance 再以新模式重启。有且仅有释放租约/无其他 active session 时允许；明确告知会丢失页面/Tab/Refs（持久登录数据保留，E02）；若其他 Session 占用则 Conflict。UI/模型结果说明重启事实，绝不宣称页面状态保留。
- **删除区分**：
  1. **移除配置**（Remove profile）：只删配置项/显示元数据；数据目录保留；若当前默认指向它则清除默认；报告“数据已保留”。UI 提供后续“删除数据”入口。不删除浏览器应用/其他 Profile。
  2. **删除数据**（Delete profile data）：用户显式确认（二次确认/输入名称）；仅允许 Profile 未被占用且无其他活跃租约；只删除 Host 固定根下带 owner marker 且 id 合法且非 legacy 共享目录的目录；浏览器必须已关闭；显示数据大小/后果；删除是显式、可审计的操作。模型工具不提供删除能力；FullAccess 的通用文件工具仍是 OS 文件权限边界（不新增 shell 拦截/sandbox）。
- **临时 Profile 清理**：BrowserSession 结束/取消释放时清理其 ephemeral 数据（若 Agent 恢复需要重新打开页面/重新登录，不保证临时数据跨宿主重启保留）；宿主启动时清理无活跃锁的遗留 ephemeral 目录（仅含 owner marker）；不因单次取消清理持久 Profile；启动失败不删持久 Profile；用户改配置不删旧数据。
- **Profile 状态展示**：`Open`（浏览器进程是否运行）、`Data`（持久化数据是否存在）、`Busy`（被哪个 Session 占用）、`Needs user sign-in` 仅由页面/用户处理流程明确呈现，不显示伪造 `logged_in` 布尔。

## 3. 为什么不需要新增 Cookie/Token 系统或数据库表

- 浏览器自身负责登录数据（cookies/localStorage/IndexedDB）的加密/迁移/过期；新建 Cookie 副本或 Token 同步会制造第二权威并破坏浏览器一致性。
- Profile 配置数量小且已有 `config_edit` 原子编辑/校验基础设施（R2 `save_default`/`add_custom_from_path`）；复用它即可；运行时占用状态用 OS flock + 内存注册表，不需要持久数据库表。
- 若未来 MuxLayer/多租户需更强 profile 目录分配，仍由 Host 的 LevelerHome 命名空间扩展，保留“Profile 清单”单一权威；不提前建数据库表。

## 4. 本轮已验证与未验证

- 已验证：当前单 Profile 位置/复用的源码事实；持久数据跨重启/跨 Headless-Headed；隔离 Profile 无数据泄漏；同 Profile 并发 Chrome 拒绝；生产 Cookie flush 竞态；Profile 目录权限现状；无既有本机 Profile 数据。
- 未验证：真实 Chrome/Edge/Brave stable 跨产品 Profile 兼容性（按风险禁止而非实验）；版本降级浏览器行为（设计为拒绝，未实机）；真实网站登录过期/验证码/MFA（只验证本地合成 cookie/storage）；Safari Profile（Safari 自动化窗口是否使用用户 Safari profile 数据仍 NOT_TESTED；设计对 Safari 不支持 Leveler 管理 Profile）。