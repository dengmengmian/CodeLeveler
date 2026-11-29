# R6-B Windows 安装器与产物

日期：2026-11-28  
结果：**安装器可构建并完成真机安装验收（未签名 RC）**

## 1. 方案

- 复用 Desktop 源码与 `@electron/packager`，新增 `apps/leveler-desktop/scripts/package-windows.mjs`。
- Runtime、`leveler-confine.exe`、`vcruntime140.dll` 放入安装包 `resources/runtime`；`main.cjs` 打包后只解析该目录。
- electron-builder 26 的 NSIS target，per-user：
  - `perMachine: false`、`allowElevation: false`、`oneClick: false`；
  - 可选安装目录、开始菜单、桌面快捷方式；卸载程序；
  - `deleteAppDataOnUninstall: false`。
- 候选版本默认 `1.0.30-r6b.1`；脚本拒绝已存在的 `v<version>` 标签，避免覆盖 `v1.0.29`。
- 签名状态用 `Get-AuthenticodeSignature` 实测写入 manifest（当前 `NotSigned`）。

## 2. Bundle 布局

```
target/desktop-rc-windows/
  CodeLeveler-win32-x64/
    CodeLeveler.exe
    resources/app/...                       （源码 + 生产 node_modules）
    packages/conversation-presentation/...  （install root，匹配 main.cjs ../../../packages）
    resources/runtime/leveler.exe
    resources/runtime/leveler-confine.exe
    resources/runtime/vcruntime140.dll
  installer/CodeLeveler-1.0.30-r6b.1-Windows-x64-Setup.exe
  manifest.json
```

修正点：Windows 的 `resources/app/src/../../../packages` 落在 **安装根目录** 的 `packages/`，不是 `resources/packages`；最初错误曾导致 renderer 协议资源 404、UI 空白，已修复并由安装验收覆盖。

## 3. 打包期校验

- Runtime/confine SHA-256 与输入一致；
- 打包 Runtime `--version` 与输入一致；
- `leveler-confine.exe -- cmd /c exit 23` 透传退出码 23；
- conversation package、marked、xterm、`src/main.cjs` 存在；
- 打包 `package.json` 版本等于候选版本；
- EXE 版本资源（FileVersion/ProductVersion/ProductName）可读；
- 安装器名称与版本资源携带候选版本；
- install/extractor 的 Authenticode 状态如实记录。

## 4. 真机安装验收

`windows-install-acceptance.mjs`（非提升、隔离目录，最终干净安装器）：

- 静默安装 19.0 s；
- 安装目录含 app/runtime/confine/vcruntime/packages；
- 安装后 Runtime `--version` 为 `1.0.29 (86dbc6ee368d)`，`runtime_info.build.revision` 与 manifest 的 `source.build_commit` 一致，`dirty=false`；
- 进程表中 Runtime 的可执行路径来自安装目录，CommandLine 为 `desktop-bridge`；
- 开始菜单/桌面快捷方式存在，卸载后移除；
- 一个真实 SSE 测试回合、窗口关闭、Runtime 10 s 空闲退出；
- 卸载后程序移除，HOME/profile 数据保留。

证据：`evidence/install/windows-install-evidence.json`。

## 5. 最终产物身份

| 产物 | SHA-256 | 身份 |
| --- | --- | --- |
| Installer | `86c0466dc09444f38f798669ba6c503a365eb42d226db595c09d877b341b0318` | `1.0.30-r6b.1`；131,592,016 bytes；NotSigned |
| App | `892548b448e6a968ca104c41aefc9356374e74f146743a7804989b7b79057f85` | FileVersion `1.0.30.6`；NotSigned |
| Runtime | `538d024a89625c8c7e9a03a924d90509c5bdb073ce3c25ed7cb54efd533d045c` | `1.0.29 (86dbc6ee368d)`；dirty=false |
| confine | `1001f823d961e0eab3d95eef4044443511f2d60f0b88b3ff5d2e97972a02faad` | `leveler-confine.exe` |
| vcruntime | `d5e4d9a3e835fa679450145d6a7d94e36573a509317111904d9b3712c30d9066` | 14.44.35211.0 |

完整 manifest 与验证状态见 `artifacts-manifest.json`。安装器与 app 均为 **NotSigned**。正式签名/公证/更新属于 R6-C。
