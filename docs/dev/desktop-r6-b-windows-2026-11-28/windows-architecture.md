# R6-B Windows 架构与能力矩阵

日期：2026-11-28  
基线：`main` @ `79a57da6` + 本轮 Windows 修复（代码提交 `237229ee`）  
结论：Windows x64 是正式 CLI 平台；R6-B 新增 Windows Desktop 打包/安装与真机验收，核心路径已实测通过。

## 1. 测试环境

| 项 | 值 |
| --- | --- |
| 主机 | `DESKTOP-6EGC57E` |
| OS | Windows 11（`WindowsProductName` 报告 Windows 10 Home Single Language，`OsBuildNumber` 26300，64-bit） |
| 会话 | `SESSIONNAME=Console`，交互桌面 |
| 账号 | `DESKTOP-6EGC57E\code` |
| 完整性 | Medium（`S-1-16-8192`） |
| Administrators | `S-1-5-32-544` 仅 deny-only（非提升令牌）；不是纯标准用户 |
| 架构 | x86_64 |
| Rust | 1.90.0（`rust-toolchain.toml`） |
| Node | 24.22.3（官方 zip，SHA-256 校验后安装在 `C:\qlab\tools`，不进入系统 PATH） |
| Electron | 44.5.1（`apps/leveler-desktop/package.json`） |
| 安装器 | electron-builder 26.18.0 NSIS，per-user |
| Provider | 真实 `taotoken` 网关 + `deepseek-v4.1-flash-1017`（配置仅从隔离副本读取，未打印密钥） |

## 2. 正式平台定义

| 平台 | 状态 | 依据 |
| --- | --- | --- |
| Windows x86_64 CLI | 正式支持 | `.github/workflows/release.yml` 构建 `x86_64-pc-windows-msvc` 并做归档冒烟 |
| Windows ARM64 | 不支持 | release matrix 无 ARM64 target；本轮 Desktop 仅打包 x64 |
| macOS arm64/x86_64 | 正式支持 | release matrix |
| Linux x86_64 | 正式支持 | release matrix |
| Windows Desktop | R6-B 前仅源码运行 | `apps/leveler-desktop/README.md` “需要从源码运行” |
| 最低 Windows 版本 | **未在仓库中定义** | 本机为 build 26300；Electron 44 自身基线需在正式发布文档中明确 |

依赖：
- Electron 自带 Chromium/Node，不依赖系统 WebView2。
- Runtime 与 `leveler-confine.exe` 由 MSVC 构建，导入 `VCRUNTIME140.dll`；Windows 自带 UCRT，但**不保证**带 VC++ Runtime。本轮把 `vcruntime140.dll` 随安装器放入 `resources/runtime`（app-local），避免要求用户预装 VC++ Redistributable。
- 不要求 Rust/Cargo/Node/npm/开发仓库即可运行安装版。

## 3. 进程与信任边界

```
Electron Main (CodeLeveler.exe)
  └─ spawn leveler.exe desktop-bridge        (JSONL over stdio)
       └─ Runtime Host / daemon              (Windows named pipe, owner-only DACL + peer SID)
            └─ Execution Host                (separate process, lifecycle lock, Job Object)
                 └─ confined child           (leveler-confine.exe, Low integrity, Job object)
```

- `src/bridge.cjs` 固定以 `desktop-bridge` 启动 Runtime；Windows 下显式 `windowsHide`。
- `main.cjs` 在打包后只使用 `process.resourcesPath/runtime/leveler.exe`；源码运行才回退 `target/debug/leveler`，并支持 `LEVELER_BINARY`。绝不从 PATH 猜测 Runtime。
- Windows IPC：`leveler-win-local-ipc` 用 named pipe，DACL 只授予当前用户 SID；连接端校验对端进程 SID 与 PID，防误连旧 Daemon。
- 协议：`leveler-client-protocol` 的 `ProtocolEnvelope` 版本为 major 1 / minor 21；major 不兼容会显式拒绝。Runtime 身份由 `BuildIdentity`（version + revision + dirty + fingerprint）提供，`RuntimeInfo` 返回给客户端；没有单独的 IPC 版本号，兼容性以 envelope major 与 BuildIdentity 表示。
- Windows 写限制：`leveler-win-confine` 降低子进程 Mandatory Integrity Label，对可写根设置 Low、受保护路径 Medium；进程树由 Job Object 管理，Host 被强杀时 kill-on-close 清理后代。`leveler-execution/src/windows_confine.rs` 负责 launcher 发现与 lease。
- 调度：`leveler-schedule` 有 Windows Task Scheduler 后端（真实 per-user 任务、LogonTrigger、无保存密码）。

## 4. 功能与验证状态

| 能力 | Windows 实现 | R6-B 前状态 | R6-B 验证 |
| --- | --- | --- | --- |
| CLI/Runtime | windows-msvc release | 正式支持 | release 构建 `1.0.29 (86dbc6ee368d)`，安装版启动通过 |
| Execution Host / Job | Job Object、kill-on-close | 代码存在，CI canary | 单测 + daemon/bridge 强杀恢复通过 |
| 写围栏 | Low IL + mandatory label | CI Windows canary | 真机 canary 5 passed |
| 路径/ACL/reparse | canonicalize + 本轮 alias 拒绝 | 部分测试 | 别名/junction 专项测试通过 |
| Media store | content-addressed + 本轮 junction 测试 | 22 tests（Unix 权限分支） | Windows junction 用例通过（21 tests） |
| Desktop 运行 | Electron 主进程已含 win32 分支 | 未验证 | 安装版真实 GUI/Dogfood 通过 |
| Desktop 安装器 | R6-B 新增 | 无 | NSIS per-user 构建、安装、卸载通过 |
| 内置终端 | 不支持（README 声明） | 明确限制 | 不纳入 R6-B PASS |
| Task Scheduler | 已有实现与历史验收 | 需回归 | trigger/execution/dedup 回归通过 |

## 5. 缺口与边界

1. 安装包未签名（Authenticode 缺失），SmartScreen 会告警；正式签名/可信更新属于 R6-C。
2. 自动更新/回滚未实现（R6-C）。
3. ARM64 未构建、未验证。
4. 仓库没有定义的 Windows 最低版本；正式发布前需明确。
5. 本机没有纯标准用户令牌；标准用户安装/运行以“非提升 Medium + deny-only Administrators”验证，纯标准用户隔离 ACL 测试标记环境限制。
6. 内置终端在 Windows 不支持，不计入本轮验收。
