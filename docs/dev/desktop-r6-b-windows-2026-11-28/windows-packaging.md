# R6-B Windows 安装器与产物

日期：2026-11-28  
状态：进行中（构建与安装结果在完成后补全）

## 1. 方案

- 复用现有 Desktop 源码与 `@electron/packager`，新增 `apps/leveler-desktop/scripts/package-windows.mjs`。
- Runtime 与 `leveler-confine.exe` 放入安装包 `resources/runtime`，与 macOS RC 同一布局；`main.cjs` 打包后只解析该目录。
- `vcruntime140.dll` 从 Visual Studio Redistributable 复制到同一目录，消除“开发机可用、干净 Windows 缺 DLL”的隐患。
- 用 electron-builder 26 的 NSIS target 生成 per-user 安装器：
  - `perMachine: false`、`allowElevation: false`、`oneClick: false`；
  - 可选安装目录、开始菜单、桌面快捷方式；
  - 卸载程序；`deleteAppDataOnUninstall: false`。
- 候选版本：默认 `Cargo patch + 1` 的 `-r6b.1` 预发布（当前 `1.0.30-r6b.1`），拒绝打包已存在的 `v<version>` 标签，避免覆盖 `v1.0.29`。
- 签名状态由脚本实际查询 `Get-AuthenticodeSignature` 写入 manifest，不声称已签名。

## 2. 产物布局

```
target/desktop-rc-windows/
  CodeLeveler-win32-x64/            （packager 输出）
    CodeLeveler.exe
    resources/app/...               （源码 + 生产 node_modules）
    resources/packages/conversation-presentation/...
    resources/runtime/leveler.exe
    resources/runtime/leveler-confine.exe
    resources/runtime/vcruntime140.dll
  installer/CodeLeveler-<version>-Windows-x64-Setup.exe
  manifest.json
```

## 3. 校验

`package-windows.mjs` 在写 manifest 前断言：

- Runtime/confine 的 SHA-256 与输入一致；
- 打包 Runtime `--version` 与输入一致；
- `leveler-confine.exe -- cmd /c exit 23` 透传退出码 23；
- conversation package、marked、xterm、`src/main.cjs` 存在；
- 打包 `package.json` 版本等于候选版本；
- EXE 版本资源（FileVersion/ProductVersion/ProductName）可读；
- 安装器与 EXE 的 Authenticode 状态被如实记录。

## 4. 待补

- 实际构建输出、SHA-256、版本资源、安装/启动/卸载结果；
- 标准用户/非提升安装证据；
- 未签名状态与 R6-C 阻断说明。
