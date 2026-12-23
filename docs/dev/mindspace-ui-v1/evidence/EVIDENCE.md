# MindSpace UI V1 Evidence（最终）

- `ux-before/`：修改前基线（96 checks PASS，16 张真实窗口截图 + `acceptance-before.json`）。
- `ux-after/`：修改后 acceptance 快照（104 checks PASS，19 张真实窗口截图 + `acceptance.json`）。
- `real-electron/`：最终 acceptance 运行目录（与 `ux-after` 同内容）。
- `final-electron/`：UX closure 最终证据（41 checks PASS，17 张 1280×800 截图 + `closure-evidence.json`）：Legacy/Disabled/未初始化/空 Vault/无权限 Space、外部引用授权/权限撤销/原件缺失、OCR 失败/无 vision、Backup/Verify/Restore/Cutover、Forget、审核全流程与 Unknown 超时、Runtime 断开/Bridge 重连、41 tabs、305 节点有界图谱。
- `validation/`：最终 Desktop build/lint/typecheck/unit（436 tests）、`./dev arch`、Rust protocol/mindspace/app-mindspace/r51/r5-routing/memory/agent 回归日志、真实 Electron acceptance 与 closure 日志。
- `EVIDENCE_MANIFEST.json`：文件大小/SHA-256、分支/提交/Tree、Runtime 二进制身份、设计参考文件 Hash（缺失 `pdf-reader.png`/原始 ZIP 如实记录）。

所有测试使用隔离 HOME/Vault/workspace 与本地测试 SSE Provider；不访问真实模型服务，不修改用户配置或真实 Vault。截图均来自真实 Electron `BrowserWindow`，不是原型静态页面。