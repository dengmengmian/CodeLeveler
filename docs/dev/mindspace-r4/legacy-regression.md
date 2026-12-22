# Legacy / R3 Regression

## 1. R4.0 baseline on main `7183ae83`

`evidence/baseline-r4.0.log`（`baseline-run.sh`）：

| Check | Result |
| --- | --- |
| `cargo test -p leveler-mindspace` | PASS（全部既有测试，含 R0–R3 核心） |
| `cargo test -p leveler-memory` | PASS（250 lib + 1） |
| `cargo test -p leveler-app --lib mindspace` | PASS（19 passed, 2 ignored 既有） |
| `mindspace_integration` 等 app 集成测试 | PASS |
| CLI `mindspace_commands` | PASS（6） |
| `cargo check --workspace --all-targets --locked` | PASS |
| `./dev arch` | PASS（50 packages，64 rules，0 ratchet） |

## 2. R4 候选回归（隔离 worktree）

`evidence/r4-candidate-validation.log`（在当前未提交工作树上运行，以实际文件内容验证）：

- `cargo test -p leveler-mindspace`：所有库测试 + r4_assets 17 项 + 既有集成测试全部 PASS。
- `cargo test -p leveler-memory`：250 + 1 PASS；未改 memory 语义。
- `cargo test -p leveler-app --lib mindspace`：19 passed, 2 ignored（既有真实 provider ignored）PASS。
- app mindspace/legacy 集成测试集（mindspace_integration、mindspace_assets、mindspace_disabled、mindspace_switch、mindspace_fail_closed、mindspace_language、mindspace_scheduler、mindspace_watcher、memory_disabled_integration、memory_integration）：结果见候选日志。
- CLI `mindspace_commands`、`mindspace_assets_commands`、`memory_commands`：见候选日志。
- protocol schema export 测试：见候选日志（R4 新增 DTO/命令/事件已重新生成 schema）。
- TUI lib 测试：见候选日志。
- `cargo check --workspace --all-targets --locked`、`./dev arch`、Desktop build+unit tests：见候选日志。

## 3. 既有功能保持

- 既有 MKP/R0–R3 服务与表未替换：Asset 为增量新表（`assets/asset_imports/asset_chunks/asset_sources`），索引为同一 `index.sqlite` 中增量表；旧 DB 打开迁移/索引 `open_existing` 兼容，不要求重写旧数据。
- 既有 Node/Source/Observation/Proposal/Revision/Forget 契约保持；扩展的 Source Forget/Node Forget 路径有测试覆盖（共享原件不被误删、仅对应派生 chunk 删除）。
- Protocol 1.25→1.26 为 additive；旧 golden 更新于 version test，schema 重新生成并测试。
- 未改 Runtime Agent Loop、Provider 协议层、Shell/Permission Mode、Memory Engine 核心；新增依赖仅位于 `capabilities/leveler-mindspace`（lopdf/zip/quick-xml/flate2），未引入新服务/第二套 Runtime。

## 4. 产品回归证据

- R4 Desktop fixture 与真实 Provider 验收均使用真实 Electron + Runtime bridge + 真实持久化/reload，同时覆盖知识空间提案/审批/提交/节点/搜索，证明 R3 知识空间路径未被破坏（`evidence/desktop-r4-fixture/`、`evidence/desktop-real/`）。
- 真实 TUI PTY 验收（`evidence/tui-pty-r4.log`）覆盖原 TUI 知识空间入口与 R4 资料 tab、Esc 恢复。
- 真实隔离 Obsidian 验收（`evidence/obsidian-r4/`）覆盖 R3 的 Vault 兼容与节点移动身份，并扩展到附件/原件重定位。
- 仍存在的历史外部门禁（全 workspace 测试、Windows/Linux、真实安装二进制 dogfood）按项目规则不在本任务重复全量执行，已在 `acceptance-matrix.md` 标注。
