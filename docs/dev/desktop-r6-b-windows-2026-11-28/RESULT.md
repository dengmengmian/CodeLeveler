# R6-B Windows 正式产品适配、安装器与真机验收

日期：2026-11-28  
代码基线：`main` @ `79a57da6` + 本轮 Windows 修复  
最终结论：**BLOCKED（完整 PASS 未达成；已完成项见下）**

> 说明：Windows 真机、真实 Provider、安装版和主要功能已完成实测并通过；但 W03 Provider 新增 GUI、W04 Model Picker 完整脚本、W21 剪贴板图片粘贴、纯标准用户令牌和远端 GitHub Actions 仍未验证。按“全部条件满足才 PASS”的标准，本轮不能写 PASS。正式发布仍受签名/更新链路（R6-C）阻断。

## 1. 环境

- Windows 11 build 26300，x64，Console 交互会话。
- 用户 `DESKTOP-6EGC57E\code`，Medium 完整性，Administrators 为 deny-only（非提升）。
- Rust 1.90.0 / Node 24.22.3 / Electron 44.5.1 / electron-builder 26.18.0。
- 真实 Provider：taotoken + `deepseek-v4.1-flash-1017`（隔离配置副本，未打印密钥）。

## 2. 安装器与产物

- 安装器：`target/desktop-rc-windows/installer/CodeLeveler-1.0.30-r6b.1-Windows-x64-Setup.exe`
- 候选版本：`1.0.30-r6b.1`（不复用已发布 `v1.0.29`）。
- App FileVersion `1.0.30.6`，ProductVersion `1.0.30-r6b.1`。
- Runtime/confine/vcruntime 均随安装器分发并校验 SHA-256；`signing = NotSigned`。
- 最终干净构建的 SHA-256 见 `artifacts-manifest.json` 与本文后续表格。

## 3. 结果摘要

| 项 | 结果 |
| --- | --- |
| 安装/卸载 | **PASS**（未提权 per-user；快捷方式；数据保留） |
| 安装版真实 Chat + Steer + 文件 + Diff + 重启 | **PASS** |
| 安装版真实 Goal | **PASS** |
| 真实 MCP / Skills / Memory / Review | **PASS** |
| Windows 安全（路径/ACL/Reparse/Artifact/媒体） | **PASS**（纯标准用户跨账户为环境限制） |
| 进程/多 Desktop/空闲退出 | **PASS** |
| Scheduler | **PASS** |
| Windows CI | 配置完成；远端未运行 |
| 剪贴板图片粘贴 | **NOT VERIFIED** |
| Provider 新增 GUI / Model Picker 完整脚本 | **PARTIAL / NOT VERIFIED** |
| 签名/自动更新/ARM64 | R6-C / 范围外，正式发布 NO-GO |

## 4. 最终回答

1. **普通 Windows 用户能否下载并安装、不依赖 Rust/Node？**  
   **能（本地未签名 RC）**：安装器为 per-user NSIS，内置 Runtime、`leveler-confine.exe` 与 `vcruntime140.dll`；非提升 Medium 用户安装/启动/卸载通过。正式分发仍需 Authenticode 签名（R6-C）。

2. **Windows 上的真实 Provider、Agent、MCP、Skills、Memory、Review、Goal 是否全部完成真实 GUI 验收？**  
   **主要项完成**：安装版真实 Chat/Steer/文件/Diff/重启、真实 Goal、真实 MCP/Skills/Memory/Review 均通过。Provider 新增 GUI 与 Model Picker 完整脚本未完成，故不能写“全部”。

3. **路径、ACL、Reparse、Artifact、图片、记忆和密钥是否具备可证明安全性？**  
   **是（本机可证明材料）**：Windows 路径别名拒绝、junction/reparse 拒绝、Permission V2 真机矩阵、Secret Broker DACL、Shell canary、Artifact 绑定/分页、媒体 junction 测试通过。跨纯标准用户读取因缺少第二账户只能以 ACL 结构证明。

4. **对话输出全过程是否稳定？**  
   **是（观测范围内）**：安装版真实多文件任务无重复 Final、无重复工具卡、无 Loading 残留；Thinking/Streaming/Tool/Steer/Final/Diff/重启截图与结构化计数一致。

5. **数据、Session、历史和长任务能否安全恢复？**  
   **是（观测范围内）**：安装版重启恢复同一 Runtime/pid 与会话历史；文件、图片、工具、Review、Memory 均有恢复证据；强杀 Desktop 的恢复未单独注入。

6. **Windows 正式发布阻断是否全部关闭？**  
   **否**。剩余：R6-C 签名/自动更新、W03/W04/W21 验证缺口、纯标准用户、远端 CI、ARM64/最低版本定义。详见 `remaining-issues.md`。

## 5. 报告与证据

- [windows-architecture.md](windows-architecture.md)
- [windows-packaging.md](windows-packaging.md)
- [windows-runtime.md](windows-runtime.md)
- [windows-security.md](windows-security.md)
- [windows-artifact-media.md](windows-artifact-media.md)
- [windows-functional-matrix.md](windows-functional-matrix.md)
- [windows-conversation-dogfood.md](windows-conversation-dogfood.md)
- [windows-scheduler.md](windows-scheduler.md)
- [windows-ci.md](windows-ci.md)
- [windows-installed-dogfood.md](windows-installed-dogfood.md)
- [windows-performance.md](windows-performance.md)
- [validation.md](validation.md)
- [remaining-issues.md](remaining-issues.md)
- `audit.html`
- `artifacts-manifest.json`
- `evidence/`（截图/原始日志/场景目录保留本地；结构化结果见报告）

## 6. Git / 发布状态

- 分支 `main`，未 push、未 tag、未 release。
- 本轮源码提交：`237229ee`（Windows 适配）、`86dbc6ee`/`96c17098`（验收记录）、`fc1e3201`/`78389f43`（安装验收与 manifest 修订）。
- 安装产物来自干净构建的代码提交，manifest 记录 `source.build_commit`。
