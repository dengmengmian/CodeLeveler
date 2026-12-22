# R1-B 平台发现矩阵

| 平台 | 只读发现来源 | 协议提示/预设 | 安全处理 | 确定性测试 | 真实验收状态 |
| --- | --- | --- | --- | --- | --- |
| macOS | Launch Services URL handlers (http/https)、default handler、`LSCopyApplicationURLsForBundleIdentifier`(预设 ids + handlers)、标准应用目录（`/Applications`、`/System/Applications`、Cryptex、`~/Applications`）、`Contents/Info.plist` CFPropertyList、`Contents/Frameworks` hint、PATH | Chrome stable/beta/canary/CFT→Chrome/CDP；Edge 家族→Edge/CDP；Chromium→Chromium/CDP；Safari→WebDriver；Brave→Cdp 提示 Unsupported；Firefox→Unknown Unsupported；ego lite→Unknown Unsupported；未知 HTTPS handler + 浏览器名/Chromium framework→Cdp/Unknown Unsupported | 无执行；非浏览器黑名单与 helper 路径过滤；Info.plist 缺失→Invalid；可执行校验；unknown/adhoc 不自动；CFT 已知预设+LaunchServices 合格 | 5 项 discover 单测 + 真实 opt-in 测试 | **PASS 实机**：CFT 两条路径（含非标准 dogfood）、Safari 系统默认、ego lite/Firefox、非浏览器过滤、0 进程 |
| Windows | `HKLM/HKCU StartMenuInternet`、`RegisteredApplications` + `URLAssociations`、`App Paths`、`UserChoice`、固定安装目录（由平台输入/预设支持）、PATH | 按 executable/注册名匹配 Chrome/Edge/Chromium 等预设；未知/不支持 | 引号/空格/参数提取 executable；`%VAR%` 经 EnvSnapshot 展开；拒绝 `.cmd/.bat`、cmd/powershell/wscript 等解释器与相对/控制字符；HKCU Unverified 不自动 | 纯解析器/注册 fixture 单测 3 项（跨平台编译） | **DEFERRED**：无 Windows 实机；`#[cfg(windows)]` 分支未交叉编译验证；fixture 不等同真机验收 |
| Linux | XDG data dirs 的 `applications/*.desktop`、Flatpak exports、Snap desktop 目录、`mimeapps.list` default、PATH；标准目录映射可由平台/预设补充 | WebBrowser 类别或 http/https MIME；预设匹配 Chrome/Edge/Chromium 等；沙箱 Flatpak/Snap 标 Unsupported | Desktop Entry 解析；Exec tokenizer/引号/field codes；拒绝 shell 元字符、sh/bash/env/python 等、相对路径；TryExec 校验；Flatpak/Snap launch_block；用户 desktop Unverified 不自动 | 桌面 Exec/TryExec/MIME/沙箱 fixture 单测 4 项 | **DEFERRED**：无 Linux 实机；`cfg(linux)` 实读取仅 host 编译，fixture 不等同真机验收 |
| 通用 | PATH 静态校验（冻结 EnvSnapshot）、去重、身份指纹、默认选择、不可用原因 | 预设数据表；未知候选不枚举新 BrowserProduct | PATH Unverified 不自动；不执行任意 wrapper；无全盘扫描/无后台扫描 | selection 10 项 + 库 75 项 | PASS 实机（macOS 组合路径） |

## 与本轮阶段的对应

- 本轮 R1-B 完整实现并实机验证 macOS 发现；Windows/Linux 按提示词只要求安全解析实现/fixture（实机验收属 R4），且未把 fixture 当作真机 PASS。
- Flatpak/Snap/批处理形式不静默执行，显式标 Unsupported/Invalid 及原因；R2 再扩展受控验证/未知协议协商。