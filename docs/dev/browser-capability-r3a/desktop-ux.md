# Desktop 与普通用户体验设计（专项 M）

> 结论先行：不新增独立导航、不改现有 Desktop UI 源码（本轮仅设计）。延续现有 **Settings → Agent 浏览器** 入口，在“默认浏览器 / 发现的浏览器（含添加/测试连接/恢复扫描）”之后增加折叠/次级 **浏览器环境（Profiles）** 区块。普通用户零配置无需任何 Profile 管理；高级用户可创建命名环境、打开有界面浏览器手动登录、关闭、查看占用、编辑显示名/默认模式、移除配置与显式删除数据。任何界面不展示无法证明的“登录成功”，不展示 cookie/token/密码，也不把 Session ID、CDP endpoint、generation、profile 锁等技术细节暴露给普通用户（技术详情仅折叠诊断）。

## 1. 现有入口与复用（源码事实）

- Desktop 设置页已有 “Agent browser” 区块（`products/codeleveler/desktop/src/renderer.mjs:13461-13850`）：保存默认浏览器（`browserSettings`/`saveBrowserSettings`）、自动发现列表（`discovered`，含状态/协议/签名/verification/capability）、Rescan、添加浏览器（原生选择器→`browserCustomAdd`）、设为默认、移除手动配置、测试连接/取消（`browserTestStart/Cancel`）、中英文文案（`data.language`）、空/加载/错误/禁用状态与长文本布局；R2 已真实验收（`r2-browser-settings-zh/en.png`）。
- 主进程 IPC 校验：`desktop/src/main.cjs:494-550`（browserSelector 禁路径/控制符/长度；custom-add 绝对路径；remove id 正则；test id/candidate 校验）；`desktop/src/preload.cjs:62-68`。
- 宿主桥：`leveler-cli/src/desktop_browser.rs`（`view_for_browser`、save/add/remove、start_test/cancel，热应用配置 `desktop_provider::reload`）；Host 侧视图 `leveler-app/src/browser_config.rs`（`BrowserSettingsView`/`DiscoveredBrowserView`/`BrowserVerificationView`）。
- 右侧手动浏览器面板（`desktop/src/browser.cjs` `ManualBrowser`，WebContentsView）是 Desktop 自己的内置浏览器，不是 Agent 浏览器（settings 文案已明示）。新 Profile UI 不得混淆两者；可在文案再次明确“这里配置的是 Agent 浏览器环境，不是右侧手动浏览器”。

## 2. 信息架构

```text
Settings
 └─ Agent 浏览器（现有入口，不新增主导航）
      ├─ 默认浏览器（现有）
      ├─ 发现的浏览器（现有：列表/扫描/添加/测试连接/删除手动配置）
      └─ 浏览器环境（新增，可折叠；普通用户默认收起的次级区块）
           ├─ 环境列表（已授权/全在本机 LEVELER_HOME 下，由 Host 管理）
           ├─ [新建环境] → 对话框/内联表单
           └─ 每行的操作：打开（有界面） / 关闭 / 设为默认？ / 编辑 / 移除配置 / 删除数据
```

- 不放入主侧边栏；不加独立“Browser Profiles”设置页面。
- “默认浏览器”保持现有选择（R2 candidate/custom/product）。Profile 是环境层，不取代“默认浏览器候选选择”；新建 Profile 时选择其绑定的浏览器（从已发现的兼容候选/内置产品中选择；不要求用户手写路径，除非高级手动添加已存在 R2 入口）。
- 临时环境不要求在 Profile 列表里创建；由系统按任务自动创建/释放。高级用户可在会话/任务详情里看到当前是否是临时环境（信息类），不提供“预创建临时环境”负担。

## 3. 关键页面布局示意（Desktop 设置内）

```text
┌─ Agent 浏览器 ───────────────────────────────────────────────┐
│ 默认浏览器 [ 自动（推荐） ▾ ]               [保存浏览器默认] │
│ 说明：浏览器工具未显式指定时使用；配置下一回合生效…          │
│                                                              │
│ 发现的浏览器                                  [重新扫描]     │
│ • Google Chrome for Testing  [候选|已验证|协议 CDP]           │
│   [设为默认] [测试连接]                                      │
│ • Brave Browser  ...      [手动添加；首次使用或测试后验证]    │
│                                             [添加浏览器]     │
│                                                              │
│ 浏览器环境（高级）                         [展开/收起]        │
│ 说明：不同用途使用独立浏览器数据与登录态；默认任务无需配置。 │
│                                                              │
│ ┌ 名称          浏览器        类型      默认模式   状态  操作 ┐│
│ │ Personal      Chrome 159    持久化    有界面    空闲  [打开][…] ││
│ │ Development   Chrome 159    持久化    无界面    空闲  [打开][…] ││
│ │ 旧项目数据     Chrome 159    旧版兼容  无界面    保留  [启用][…] ││
│ └────────────────────────────────────────────────────────────┘│
│ [+ 新建浏览器环境]                                           │
└──────────────────────────────────────────────────────────────┘
```

- 行内“打开”对有界面模式启动 headed 浏览器窗口（用户手动登录）；对无界面模式提供“打开（无界面）”或“测试打开”并显示连接状态（不展示页面内容）。打开期间行状态 `使用中：<会话名/任务标题>`，按钮变为“关闭”。若另一会话/进程占用：状态 `占用中（其他任务）`，禁用“打开/删除数据”，提供“查看占用”说明，不强行关闭他人。
- 类型列：`持久化`（用户创建）、`临时`（仅任务内环境时在会话状态处展示，不在设置列表常驻）、`旧版兼容`（legacy 项目 Profile，只读展示+“转换为命名环境/删除数据”显式动作）。
- 默认模式列：`无界面` / `有界面`（可编辑默认模式；修改只影响下次打开，不热切换正在运行的实例）。
- 操作菜单（`…`）：编辑显示名/默认模式/绑定浏览器（若未使用）；移除配置（保留数据）；删除数据…（危险色，仅未占用）。
- 新建环境对话框：名称（显示名，1–120 字符无控制符，可重名提示）；浏览器（选择已发现兼容产品/候选，显示版本/渠道，不选真实用户 Profile）；默认模式（无界面/有界面）；类型固定持久化（临时自动）；保存后创建 0700 数据目录但不启动浏览器；绑定要求升级兼容/降级保护由 Host 展示说明。
- 登录流程：用户点击 `Personal` 的“打开（有界面）”→ 弹出独立 Chrome 窗口（隔离 Profile，不是用户日常 Chrome）→ 用户自行登录网站（验证码/MFA 由真实网站完成）→ 用户关闭窗口 → 列表状态更新为 `空闲`，数据保留。UI 不显示“已登录 GitHub/Gmail”，只显示“浏览器已关闭；配置与数据保留（上次使用：刚刚）”。可提供“打开以检查/重新登录”。

## 4. 任务运行期间的状态展示

信息放置：
1. 工具活动/工具结果行：现有结果已含 `browser: <display_name> (<candidate>, <protocol>) <version>`；目标追加 Host 环境标签与模式（如 `environment: Personal · 有界面` 或 `临时环境`），仅来自 Host 事实，不展示 ID/路径/CDP endpoint。
2. 会话页面的浏览器活动摘要（复用现有 activity / rightbar 入口）：当模型使用 browser 工具时，可在既有 activity hover/对话工具行展示“当前使用：Personal（持久化 · 无界面）”或“临时环境（任务结束释放）”；占用冲突时显示结构化 Busy；不新增常驻大面板。
3. 需要用户处理（登录过期、验证码、权限、窗口需可见）：由真实页面结果/模型澄清或 Host 确认呈现“需要你在浏览器中处理（打开有界面环境）”；不把网站登录过期标记成永久状态；不替用户绕过认证。
4. 连接有效性：来自真实 BrowserStatus/工具结果（Live/Disconnected/旧页面关闭）；不显示未经证明的 Live。
5. 普通用户界面不显示：Session ID、BrowserSession ID、CDP URL/端口、generation、DevToolsActivePort、profile 绝对路径、锁文件、cookie/token/密码、Profile 内部文件。技术详情折叠在“诊断/技术详情”（复用现有 discovered 技术区风格），仅显示候选身份/协议/能力/验证原因，不显示敏感数据。

## 5. 状态矩阵（UI 行为）

| 状态 | 展示 | 操作 | 说明 |
| --- | --- | --- | --- |
| Loading | 骨架/“读取浏览器环境…” | 禁用新建/打开 | 复用现有 agent browser loading |
| Empty | “还没有浏览器环境。普通任务自动使用临时环境，无需配置。” | 新建环境（高级）/打开帮助 | 普通用户无需操作 |
| Error（读取/加载失败） | 错误文案+重试（不显示内部栈/路径；错误详情脱敏） | 重试 | 复用现有 settings-note error |
| Creating/Verifying candidate | 行/按钮 busy | 禁用重复提交 | 不伪造可用 |
| Open（Headed） | “浏览器窗口已打开；请在窗口中自行登录，完成后关闭窗口。” | 关闭窗口 | 真实窗口关闭后检测进程退出→空闲；不展示登录成功 |
| Open（Headless） | “环境正在使用（任务：…）” | 查看占用/关闭（仅 owner 或用户确认关闭自己启动的） | 任务结束/空闲策略自动关闭或保留至 Session 结束 |
| Busy（other session/process） | “正在被 <显示名/会话> 使用” | 打开禁用；删除数据禁用；可提示“关闭对方后重试/选择其他环境” | 不自动队列/不抢锁/不杀他人 |
| Needs user action | “需要登录/验证” | “打开有界面环境” | 由实际页面/模型报告触发；不写永久状态 |
| 降级/版本不兼容 | “浏览器版本较新/旧，无法安全打开此环境” | 查看原因/选择其他兼容浏览器/新建环境 | 不自动清数据 |
| Deleting data | 二次确认对话框，列出数据大小/不可恢复/浏览器已关闭；按钮危险色 | 确认删除/取消 | 仅 Host 检查锁/owner marker 后执行；失败不清一半并给出原因 |
| Long text/长名称 | 省略+tooltip/换行不溢出 | — | 窗口 900px/窄屏 1200? 现有设置布局；键盘 Tab/Enter/Esc 关闭对话框，focus 回触发按钮 |

## 6. 删除确认与恢复策略

- **移除配置**：普通确认；文案“移除配置，保留浏览器数据（登录态/站点数据仍在磁盘）”；若为默认/被会话引用说明影响；不删除浏览器应用/数据目录/其他环境。
- **删除数据**：危险二次确认，默认按钮为“取消”；可要求输入环境显示名确认；显示“此操作删除该环境保存的站点登录数据/本地存储，无法恢复；不会删除浏览器应用或你的日常浏览器数据”；若占用/运行中禁用并解释；执行后保留环境配置或同时移除由 UI 明确选择（默认：删除数据后配置也可保留为空环境，再次使用为全新数据；或提供“同时移除配置”复选框）。
- **旧版项目数据（legacy）**：升级后首次检测到非空 legacy 目录时一次性提示（Desktop 可展示在设置/启动通知）：“旧版本保存的项目浏览器数据仍在原位置，未被使用或删除。”操作：`启用为环境`（创建 legacy 绑定 Profile 配置，仍指向原目录，需用户显式选择——不复制/不移动）或 `保留不动`；删除数据需显式危险确认。旧版本回滚继续使用原目录。
- **恢复**：移除/删除失败可恢复：删除采用先校验锁+owner marker，失败不修改；若部分失败明确报告已完成/未完成；不做自动后台清理；配置编辑沿用 `config_edit` 并发检测/原子写。

## 7. 对应 CLI / TUI 的最小必要交互

- 现有 CLI（R2 保留）：`leveler browser list [--json]`、`rescan`、`test <candidate> [--json]`（只读诊断/隔离测试，不启动项目 Browser、不触碰 Profile）。
- 新增（R3-C 最小 CLU）：复用同一 Host API：
  - `leveler browser profiles list [--json]`（显示名称/浏览器绑定/类型/模式/占用状态；不打印路径/数据内容）；
  - `leveler browser profiles create --name <显示名> --browser <candidate|product> [--mode headless|headed]`；
  - `leveler browser profiles open <name|id> [--headed|--headless]`（打开有界面用于手动登录；无界面打开可检测连接后关闭或按任务使用；打开管有界面时阻塞到窗口关闭或后台启动）；
  - `leveler browser profiles close <name|id>`（仅关闭自有/无其他占用的实例）；
  - `leveler browser profiles remove <name|id>`（仅移除配置，保留数据）；
  - `leveler browser profiles delete-data <name|id> --confirm`（危险，仅未占用）。
  - 错误退出码区分 Busy（如 75? 或现有约定）、未找到、未确认；不通过命令行传 Profile 路径。
- TUI：**不新增独立 Profile 管理界面/导航**；普通用户零配置不变；浏览器工具结果/活动显示环境标签与模式；当需要手动登录时模型/界面提示“打开有界面浏览器完成登录（可在 Desktop 设置或 `leveler browser profiles open <name>` 打开）”。TUI 的用户直接 `!command`/终端仍只执行用户命令，不代管 Browser。Profile 设置属 Desktop/CLI 高级入口，避免 TUI 信息过载。
- 未来 MuxLayer：可有自己的 Assistant 设置 UI；不依赖上述 CodeLeveler 文案/布局。

## 8. 文案与验收要点

- 中英文同步（现有 `data.language` 机制）：许可字段示例：环境、临时环境、持久化、旧版兼容、使用中、占用中、保留数据、删除数据、需要登录、打开浏览器。
- 禁止展示原始 cookies/token/password/Profile 内容；不展示不可证明的登录成功；不把右侧手动浏览器与 Agent 环境混淆。
- 验收：真实 Electron/UI 手动或脚本（R3-C）：空/加载/错误/占用/Loading/删除确认/窗口变化/键盘焦点/Esc 回退/长中文名/长浏览器名不溢出；打开 headed 窗口真实登录合成页面→关闭→环境空闲；占用时按钮禁用；删除数据二次确认后仅目录清理，不影响其他环境/应用；旧版 legacy 提示与保留行为 fixture 验证。