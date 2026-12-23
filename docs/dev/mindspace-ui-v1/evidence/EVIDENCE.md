# MindSpace UI V1 Evidence（最终 Integration 版）

- `ux-before/`：修改前基线（历史）。
- `ux-after/`：R5 UX refinement 快照（历史）。
- `real-electron/`：最终 main 真实 Electron acceptance（**104 checks PASS**，19 张截图 + `acceptance.json`，`1.0.30 (a1f2d6d1d98a)`）。
- `final-electron/`：最终 main UX closure（**42 checks PASS**，17 张 1280×800 截图 + `closure-evidence.json`）：Legacy/Disabled/未初始化/空 Vault/无权限 Space、外部引用授权/权限撤销/原件缺失（权限与缺失分离）、OCR 失败/无 Vision（友好中文 + 技术信息）、Backup/Verify/Restore/Cutover、Forget、审核全流程与 Unknown 超时、Runtime 断开/Bridge 重连、41 tabs、305 节点有界图谱。
- `final-integration/`：Final Integration 候选证据（`validation/` 门禁日志、`attention/` 20 checks + 6 图、`graph10k/` 13 checks + 图、5 套件运行日志与 `electron-suite-summary.log`）；其中 attention/ 与 graph10k/ 的 JSON/截图已替换为最终 main 运行结果（`1.0.30 (a1f2d6d1d98a)`），验证日志保留在 `final-main/`。
- `final-integration/validation/`：Desktop 447 unit、build/typecheck/lint、`./dev arch`（50 packages/64 rules）、workspace check、clippy 0 warnings、Rust mindspace 138 / protocol 177 / app 60 / tui 10 / memory 250 / agent 788；保留首次备份 walk race 失败日志与修复复跑记录。
- `final-visual/`：最终 main 视觉矩阵 **40 张真实 Electron 截图**（4 组 × 浅/深 × 1280/960/1600 + 审核操作/Issue 补充，`1.0.30 (a1f2d6d1d98a)`）+ `visual-evidence.json`（15 checks PASS，含跨轮询滚动保持）+ 离线 `gallery.html`。
- `final-main/`：最终 main 干净源码验证日志、JSON evidence 与二进制身份（详见 `final-main-validation.md`）；`final-main/validation/history-c03bb6ed-visual-failure/` 保留首次复验失败的 visual 证据（审核轮询滚动重置，修复于 `f9ceefd4`）。
- `validation/`（旧目录）与 `EVIDENCE_MANIFEST.json`：保留为上一轮 UX refinement 历史快照；本轮最终身份以 `final-integration/electron-suite-summary.log`、`final-main/validation/` 为准。

所有测试使用隔离 HOME/Vault/workspace 与本地测试 SSE Provider；不访问真实模型服务，不修改用户配置或真实 Vault。截图均来自真实 Electron `BrowserWindow`，不是原型静态页面。