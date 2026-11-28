# R6-B Windows 正式产品适配、安装器与真机验收

日期：2026-11-28  
基线：`main` @ `79a57da6`（工作树含本轮改动）  
最终结论：**进行中**（待全部验证与证据填入后改为 PASS / FAIL / BLOCKED）

## 1. 环境

- Windows 11 build 26300，x64，Console 交互会话。
- 用户 `DESKTOP-6EGC57E\code`，Medium 完整性，Administrators 为 deny-only（非提升）。
- Rust 1.90.0 / Node 24.22.3 / Electron 44.5.1 / electron-builder 26.18.0。
- 真实 Provider：taotoken + `deepseek-v4.1-flash-1017`（隔离配置副本，未打印密钥）。

## 2. 安装器与产物

待填：installer 路径、SHA-256、Runtime SHA-256、版本、signing 状态。

## 3. Runtime / Bridge 架构

待填摘要，详见 [windows-architecture.md](windows-architecture.md) 与 [windows-runtime.md](windows-runtime.md)。

## 4. 普通用户安装

待填：非提升安装、快捷方式、启动身份、卸载、数据保留。

## 5. Provider 真实调用

待填。

## 6. Chat / Plan / Goal / Budget

待填。

## 7. MCP / Skills / Memory / Review

待填。

## 8. 文件 / Diff / 图片 / Artifact

待填。

## 9. ACL / Reparse / 路径安全

待填。

## 10. 进程 / 崩溃 / 恢复

待填。

## 11. Scheduler

待填。

## 12. 中文输入法 / 拖放

待填（环境是否具备真实 IME 需实测）。

## 13. 真实对话 Dogfood

待填。

## 14. Windows CI

待填。

## 15. 性能与资源

待填。

## 16. 迁移与兼容

待填。

## 17. 修复与提交

待填。

## 18. Git / 发布状态

- 分支：`main`；不 push、不 tag、不 release。
- 预期本地提交与工作树状态待填。

## 19. 剩余问题

详见 [remaining-issues.md](remaining-issues.md)。

## 20. 报告与证据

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
- `evidence/`

## 21. 最终回答

1. 普通 Windows 用户能否下载并安装、不依赖 Rust/Node？**待定**
2. 真实 Provider/Agent/MCP/Skills/Memory/Review/Goal 是否全部真实 GUI 验收？**待定**
3. 路径、ACL、Reparse、Artifact、图片、记忆和密钥是否具备可证明安全性？**待定**
4. 对话输出全过程是否稳定？**待定**
5. 数据、Session、历史和长任务能否安全恢复？**待定**
6. Windows 正式发布阻断是否全部关闭？**待定**
