# R1-B 实现说明

## 1. 发现输入与平台模块（`capabilities/leveler-browser/src/platform.rs`）

- `OsApplication` 仅承载只读元数据：bundle/desktop id、display、executable/application path、version、URL schemes、framework hint、来源、信任、launch_block。
- `DiscoveryInput` = 应用元数据列表 + OS 默认浏览器标识；`DiscoveryInput::system(env)` 按平台读取；`DiscoveryReport` 由 `discover_from_input(env, input)` 统一计算，测试/host 可注入确定性输入。
- macOS：
  - 使用 CoreServices Launch Services `LSCopyAllHandlersForURLScheme`（http/https）、`LSCopyDefaultHandlerForURLScheme("https")`、`LSCopyApplicationURLsForBundleIdentifier`（已知预设 bundle ids + handler ids）解析已注册应用（包括非标准目录路径）。
  - 固定应用目录（`/Applications`、`/System/Applications`、Cryptex Safari 目录、`$HOME/Applications`）只检查已知应用名及名称含浏览器关键词的 `.app`，不全盘扫描。
  - Info.plist 用 CoreFoundation `CFPropertyListCreateWithData` 只读解析；读取 bundle id/name/executable/version/URL schemes；framework hint 读取 `Contents/Frameworks` 目录名。
  - 发现过程不执行任何候选、不启动浏览器、不修改默认 handler。
- Windows：
  - 真实读取（`cfg(windows)` + workspace 已使用的 `winreg = 0.55`）：`HKLM/HKCU StartMenuInternet`、`App Paths`、`RegisteredApplications`、`URLAssociations`、`UserChoice`；HKCU/不可信来源标 Unverified 不自动选择。
  - 纯解析器（全平台可单测）：引号/空格/`.exe` 路径提取、`%VAR%` 仅按冻结 `EnvSnapshot` 展开、绝对路径校验、拒绝 `.cmd/.bat`、`cmd.exe/powershell/...` 解释器及控制字符；参数不拼接执行。
- Linux：
  - XDG data dirs + Flatpak exports + Snap desktop directories 读取 `.desktop`；解析 `[Desktop Entry]`、Categories/MimeType/x-scheme-handler、Name；忽略本地化 Name\[xx] 机械身份。
  - `Exec` tokenizer 实现引号/转义/field codes；拒绝未引用 shell 字符 `;|&<>` 反引号/`$`/换行、shell/interpreter 程序（sh/bash/env/python/...）、相对带路径 Exec；`TryExec` 校验；合法绝对/ PATH 可执行经 `validate_executable`。
  - `flatpak`/`snap` 或 `/snap/` 形式标记 `launch_block` → Unsupported（不执行沙箱 launch form）；系统目录 StandardInstall，用户目录 Unverified 不自动。
  - MIME `mimeapps.list` `[Default Applications]` 解析默认 desktop id（只读）。
  - `cfg(linux)` 实际目录读取；解析器在所有平台单测。

## 2. 候选模型与预设（`discover.rs`）

- `DiscoveredBrowser`：`id`（preset:path-hash）、可选 `product`、display/channel/version、executable/application_path、launcher、origin、protocol_hint、trust、status（Candidate/Invalid/Unsupported）、reason、is_os_default、auto_eligible、identity_fingerprint。
- 内置预设数据表 `PRESETS` 覆盖 Chrome stable/beta/canary/CFT、Edge stable/beta/dev/canary、Chromium、Safari、Brave、Firefox、ego lite；按 bundle id / desktop id / app 名 / executable 名匹配；未知 HTTP/HTTPS handler 仅在具浏览器特征或 Chromium framework hint 时进入 Unknown 候选；非浏览器黑名单（iTerm/Downie/ima/cmux/DoubaoWork helper）及 `/Contents/Helpers/` 过滤。
- 去重按规范化 executable/application path（保留较可信来源）；不同路径/版本/渠道不合并；`identity_fingerprint` 含 canonical path+version+size+mtime，升级/替换变化。
- 状态：已知支持预设且可执行有效 → Candidate；可执行无效/缺失/未安装残留 → Invalid + 原因；已知不支持产品/未知浏览器/沙箱 → Unsupported + 原因；Safari WebDriver launcher 复用 `/usr/bin/safaridriver` 并校验，an app executable must exist.
- 信任：`Registered`（Launch Services/标准 app/系统注册来源）、`StandardInstall`、`Unverified`（PATH/用户 desktop/HKCU）；`auto_eligible = Candidate && product != None && product != Safari && trust != Unverified`；PATH 候选仅可显式/配置使用，不自动默认执行。

## 3. 选择与 Session（`session.rs`）

- `Browser` 持 `DiscoveryMode::{System, Input}` 与进程内 `DiscoveryReport` 快照；`refresh_discovery()` 重新查询/重验，`new_with_discovery` 为确定性测试/host 注入。
- `resolve_selection`：显式 → 同产品最佳候选；配置 → 同产品最佳候选，失败附 `candidates_summary()`；无显式/配置 → `automation_default()`：合格 OS 默认（仅支持 CDP 且 auto-eligible，Safari 排除）→ Chrome → Edge → Chromium；PATH/未验证永不自动默认。
- `ensure_live` 用 `resolve_launcher`（失败时刷新一次重试）校验目标后再关闭旧浏览器；其他 Session 冲突保护与 R1-A 保持；`refresh_discovery` 不触碰 live。
- App 的 `capability_availability` 在 turn 边界刷新一次发现；能力可用条件为 `has_supported_candidate || live_product().is_some()`；不存在任何受支持候选时 Browser pack 不注册并在 `CapabilityDisclosure` 写入 `unavailable_detail`（含候选列表/原因）。

## 4. 设置与 Desktop

- `browser_config.rs`：保留 `configured/effective/options/restart_required` 兼容；新增 `effective_label/effective_candidate/discovered`（开放候选列表，含 unsupported/invalid/unsupported reason/path/source/state/trust/auto_eligible/is_os_default）；`view` 每次真实重新扫描；`view_with_input` 供确定性测试；`save` 兼容旧 4 产品。
- Desktop renderer/styles：新增「发现的浏览器」列表、状态徽章、系统默认标记、原因、折叠路径/details、重新扫描按钮；默认菜单使用 `effective_label`；保持现有设计语言与中文界面；保存仍提示重启 Runtime（`restart_required: browser`）。
- `desktop_browser::view/save` 经由 bridge 原样消费新 view；重扫调用同一 `browser_settings` 请求，无新权限/新工具。

## 5. 依赖与边界

- macOS 使用原生 CoreFoundation/CoreServices FFI（无新增依赖）；Windows 复用 workspace 已锁定的 `winreg 0.55`（MIT/Apache-2.0，已有其他 crate 使用；Cargo.lock +1 依赖声明）；Linux 仅 std。
- 未新增 crate/trait 管理器/注册表/权限系统/常驻服务；发现输入是数据对象，现有 Browser/Authority 仍唯一执行与授权路径。