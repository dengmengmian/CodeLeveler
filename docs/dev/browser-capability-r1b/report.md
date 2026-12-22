# R1-B 总报告

## 结论

R1-B 在当前 macOS 真机和真实 Electron/Provider 环境下达到验收条件。核心交付是「只读 OS 发现 → 统一候选 → 合格默认选择 → 暴露与失败解耦 → 真实启动与页面副作用」的闭环，且没有把发现层变成权限系统，没有新增第二 Runtime/Router/Manager/crate，也没有提前实现 R2 的未知浏览器通用协议探测、自定义 executable 或手动注册。

- 基线 main：`ce744431c01e670d2d52455b692f6d4d364c8c89`（tree `19306df496d40d7c7d6c264afe4dda971c70121a`）
- 分支/Worktree：`browser/r1b-zero-config-discovery` / `CodeLeveler-browser-r1b`
- 产品提交：`d1db043a344e52f155b599a13b6f1fc3103dca84`（主体）+ `0af443adb498b8664c7bdc93990165beade67449`（host-neutral 错误文案收口，最终）
- 最终 product tree：`a78c4f9a47fe5e2043a37becdbf08a36494d8419`
- 候选 release：`target/release/leveler`，`1.0.30 (0af443adb498)`，SHA-256 `c796895a06b921ccd8e5f792b5123e58cdd02e4d817818cd7a8f21ce90701e30`
- 安装版 `/opt/homebrew/bin/leveler` 仍为 `1.0.30 (712a3e40b852)`，SHA-256 `7466748733de109f3323ff3d1518ec824d88e017e34b410bf0a586ec6d170c12`，未替换。

## 实现范围

| 层 | 改动 |
| --- | --- |
| `leveler-browser` 发现 | 新增 `platform.rs`：macOS Launch Services + CFPropertyList/Info.plist 只读 FFI、标准应用目录；Windows `winreg` start menu/RegisteredApplications/App Paths/UserChoice + 纯解析器；Linux XDG desktop/MIME/Flatpak/Snap 解析器与只读读取；无候选执行、无全盘扫描、无 shell/批处理执行 |
| 候选与选择 | 开放 `DiscoveredBrowser` 模型（产品可选、渠道、版本、来源、路径、协议提示、信任、状态、原因、OS 默认、自动资格、身份指纹）；数据化产品预设表；按规范身份去重；浏览器升级/替换指纹失效；显式/配置/自动选择分离；PATH 未验证不自动启动 |
| 运行时与能力暴露 | `Browser` 新增发现快照/刷新/`has_supported_candidate`/`unavailable_detail`；App turn 边界刷新，失败时重试刷新一次；`capability_availability` 用「任一受支持候选存在或已有 live」，默认失败不再隐藏整个 Browser pack；无候选时 capability `detail` 给出原因；live session 在刷新/默认失败后保持 |
| 设置 | `browser_config::view` 增加 `discovered` 列表、effective candidate/label/state/reason/path/技术字段；保留旧 `options`/`[browser].default`/`restart_required` 兼容；Desktop 设置新增发现列表、系统默认/未验证/不可用/不支持状态、折叠技术路径、重新扫描按钮（实际调用 bridge 新扫描，无需重启 Runtime）；保留保存默认与重启提示 |
| Desktop 测试 | 新增 `r1b-browser-discovery.mjs` 真实 Electron/Runtime 验收脚本及 package script；保留真实 UI 验证证据 |

## 真实验收结果

- **macOS 真实 OS 发现**：Launch Services 真实返回 Default `com.apple.Safari`、Chrome for Testing 两条安装路径（含非标准 dogfood 路径 `/Users/mengmian/Develop/app/dengmengmian/dogfood/.local/harnesses/browser/chrome-mac-arm64/...` 与 `/Applications/...`）、Safari、ego lite、Firefox Developer Edition；过滤 iTerm/Downie/ima/cmux/DoubaoWork 非浏览器 handler；PATH 悬空 wrapper 为 `Unverified` 候选且不自动选择；5 次发现扫描 0 新浏览器进程。
- **真正零配置 E2E**：隔离 `LEVELER_HOME` 无 `[browser]`、无自定义 executable、无 PATH wrapper、无候选注入、`PATH=/usr/bin:/bin:/usr/sbin:/sbin`、隔离 HOME；真实 Provider `taotoken/glm-5.3-taotoken`；Agent 启用 browser → navigate `/form` → snapshot → fill `ada` → select `admin` → click Submit → snapshot；服务端收到 `POST /submit` 记录 `{"name":"ada","role":"admin"}`，页面结果 `submitted: ada as admin`；0 错误、0 残留。
- **真实默认选择失败**：隔离配置 `[browser] default="edge"`（真实未安装），真实 CFT 可用；browser 能力仍 `available=true` 并成功 enable；默认 navigate 返回 `edge is configured as [browser].default, and not installed... candidates: supported: safari (Safari, requires Remote Automation), chrome (Google Chrome for Testing); discovered: ...`；未隐式替换；随后显式 `browser=chrome` 真实启动并完成同样 POST 任务；0 残留。
- **真实 Desktop/Electron**：真实渲染 5 个候选（2 CFT、Safari、ego lite、Firefox），状态/系统默认/Remote Automation caveat/原因正确；非浏览器不出现；重新扫描键盘操作、无浏览器进程；路径折叠与窄窗口 0 横向溢出；保存 Chrome → 重启提示 → 重开设置保持 → 恢复自动；空态 UI 由隔离空 IPC 响应验证（说明为 UI 分支，不冒充真实 OS 空环境）。
- **回归**：R1-A 12/12 真实 Chrome for Testing 验收在最终源码上通过；真实 macOS 发现 opt-in 测试通过；workspace 测试/检查/clippy/fmt/arch 通过。

## 性能与开销（摘要）

- CLI 启动中位数 9.55ms（R1-A 8.71ms），设置发现/扫描热请求中位数 2.30ms（R1-A 0.34ms；多出的约 2ms 来自真实 Launch Services/Info.plist 读取，冷 bridge 16.61ms vs 8.53ms）；扫描期间额外进程 0；未发现明显回归。
- 零配置首个浏览器 navigate 工具耗时 484ms（全新 profile + 启动 CFT + 导航）；默认失败错误 23ms；显式 chrome 导航 543ms；Browser 工具仍为 3 个；初始 surface 2996 tokens，启用后总 surface 3882 tokens（loaded_schema_tokens 886）。
- 真实 Provider 零配置样本：7 requests，input 56,757 / cached 53,658 / output 418 / reasoning 104，wall 15.97s，BCT 12.94s，SCT 15.61s，closeout 2.67s；默认失败样本：8 calls，wall 20.05s，BCT 17.17s，SCT 19.68s，closeout 2.51s。单样本真实模型仅作行为/回归观察，不宣称统计优势。

## 剩余限制与未验证项

1. **Windows/Linux 实机**：已完成安全解析器、fixture 单测、平台条件实现与 host 编译；未在真实 Windows/Linux 机器运行，标 DEFERRED；Windows `#[cfg(windows)]` 分支未交叉编译验证（无已安装目标）；Linux 平台读取分支同样仅 host 编译+解析 fixture，不冒充实机通过。
2. **未知浏览器通用协议探测**：Firefox/ego lite/Brave/未知 Chromium 候选被发现并列示为 `Unsupported`，不自动执行；完整协议探测/能力协商/自定义 executable/手动添加留 R2。
3. **PATH 冻结快照**：运行期新增 OS 注册/标准目录浏览器在下一 turn/设置重扫可发现；向冻结 PATH 新增目录仍不在同一快照内自动出现（需重扫/重启），已如实说明。
4. **Tauri/签名信任**：本轮信任分层按“已知预设 + OS 注册/标准目录 + 静态可执行校验”判定，不做代码签名/TeamIdentifier 验证；adhoc CFT 作为已知预设可自动使用，签名强校验/未知候选信任策略留 R2/R4。
5. **Desktop 空态**：真实机器始终有系统浏览器候选，因此空态以隔离空 IPC 负载在真实 Electron 渲染器验证，不是无浏览器真机。
6. **同一 Session 的旧 browser 参数**：`browser` 参数仍接受 4 个既有产品 id；CFT 映射到 Chrome 族自动使用；开放 candidate id 直接传参、手动选择未知候选留 R2。
7. **Safari**：仍 opt-in，未真实启动 Safari WebDriver；`requires Remote Automation` 状态诚实显示；真机 Safari 验证 R4。
8. **Windows 批处理/Flatpak/Snap 启动**：安全拒绝/标记 Unsupported，不执行任意 wrapper/沙箱形式。

## 最终状态

见 [README.md](README.md) 与 [integration.md](integration.md)。R1-B 当前可执行范围 `R1B_OVERALL_CLOSURE=PASS`；上述平台/协议边界未冒充通过。